//! The New task dialog's project, repository and risk, its validation and
//! the `task.create` payload (a port of the former workbench
//! `NewTaskDialog`). The harness instance and model are a
//! [`HarnessSelection`] with [`PickerSpec::new_task`].

use crate::api::{Harness, Project, Repository};
use crate::attachments::{self, Attachment};
use crate::harness::{HarnessPolicy, HarnessSelection, PickerContext, PickerSpec};
use serde_json::{json, Map, Value};

pub const TITLE_REQUIRED: &str = "A title is required.";
pub const NO_REPOSITORY: &str =
    "This project has no repository yet. Open its settings and add one before creating a task.";
pub const GATE_HINT: &str = "Every run gets its own git worktree and branch. High and critical risk tasks park in Needs Action until approved. Autopilot owns that gate — retries and follow-up runs keep it, and the harness is never asked mid-run.";
pub const OBJECTIVE_PLACEHOLDER: &str = "What outcome should the agent produce? Acceptance criteria help. Drag images here or attach them for visual context.";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Risk {
    #[default]
    Low,
    Medium,
    High,
    Critical,
}

impl Risk {
    pub const ALL: [Risk; 4] = [Risk::Low, Risk::Medium, Risk::High, Risk::Critical];

    pub fn key(self) -> &'static str {
        match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
            Risk::Critical => "critical",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Risk::Low => "Low",
            Risk::Medium => "Medium",
            Risk::High => "High — requires approval",
            Risk::Critical => "Critical — requires approval",
        }
    }
}

/// The hint under the harness choice when the project narrows the fleet.
pub fn allowed_hint(harnesses: &[Harness], policy: &HarnessPolicy) -> Option<String> {
    let allowed = policy.allowed.as_ref()?;
    if allowed.is_empty() {
        return Some(
            "This project has no harness assigned yet. Open its Harnesses tab to choose one."
                .to_owned(),
        );
    }
    let names: Vec<&str> = allowed
        .iter()
        .map(|adapter| {
            harnesses
                .iter()
                .find(|h| h.adapter.as_deref() == Some(adapter.as_str()))
                .map_or(adapter.as_str(), |h| h.name.as_str())
        })
        .collect();
    Some(format!("Allowed by this project: {}.", names.join(", ")))
}

/// The dialog's own state: everything else is derived per render.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskDraft {
    pub project_id: String,
    pub repo_id: String,
    pub risk: Risk,
    /// `None` until the user chooses: the project's default applies.
    selection: Option<HarnessSelection>,
}

impl TaskDraft {
    /// The open project when it exists, else the first one.
    pub fn new(projects: &[Project], focused: Option<&str>) -> Self {
        let project = focused
            .and_then(|id| projects.iter().find(|p| p.id == id))
            .or(projects.first());
        Self {
            project_id: project.map(|p| p.id.clone()).unwrap_or_default(),
            ..Default::default()
        }
    }

    /// A new project starts again from its own default harness.
    pub fn set_project(&mut self, project_id: String) {
        if project_id != self.project_id {
            self.project_id = project_id;
            self.repo_id.clear();
            self.selection = None;
        }
    }

    pub fn selection(&self, ctx: &PickerContext) -> HarnessSelection {
        self.selection
            .clone()
            .unwrap_or_else(|| HarnessSelection::project_default(ctx))
    }

    pub fn set_selection(&mut self, selection: HarnessSelection) {
        self.selection = Some(selection);
    }

    pub fn resolve<'a>(&self, projects: &'a [Project]) -> Resolved<'a> {
        let project = projects.iter().find(|p| p.id == self.project_id);
        let policy = project
            .map(|p| HarnessPolicy::read(&p.configuration))
            .unwrap_or_default();
        let repositories = project.map_or(&[][..], |p| p.repositories.as_slice());
        let repo = repositories
            .iter()
            .find(|r| r.id == self.repo_id)
            .or(repositories.first());
        Resolved {
            project,
            project_id: if self.project_id.is_empty() {
                projects.first().map(|p| p.id.clone()).unwrap_or_default()
            } else {
                self.project_id.clone()
            },
            policy,
            spec: PickerSpec::new_task(),
            repositories,
            repo,
        }
    }
}

/// The dialog as it renders: the draft applied to the current snapshot.
#[derive(Debug, Clone)]
pub struct Resolved<'a> {
    pub project: Option<&'a Project>,
    pub project_id: String,
    pub policy: HarnessPolicy,
    pub spec: PickerSpec,
    pub repositories: &'a [Repository],
    pub repo: Option<&'a Repository>,
}

impl Resolved<'_> {
    /// A known project without a repository cannot take a task.
    pub fn needs_repository(&self) -> bool {
        self.project.is_some() && self.repositories.is_empty()
    }

    /// `task.create`, or the sentence the web shows instead.
    pub fn payload(
        &self,
        title: &str,
        objective: &str,
        risk: Risk,
        images: &[Attachment],
        selection: &HarnessSelection,
        ctx: &PickerContext,
    ) -> Result<Value, String> {
        if title.trim().is_empty() {
            return Err(TITLE_REQUIRED.to_owned());
        }
        let fields = selection.request(ctx)?;
        let mut payload = Map::new();
        payload.insert("projectId".into(), json!(self.project_id));
        if let Some(repo) = self.repo {
            payload.insert("repoId".into(), json!(repo.id));
        }
        payload.insert("title".into(), json!(title.trim()));
        payload.insert("objective".into(), json!(objective.trim()));
        payload.insert("risk".into(), json!(risk.key()));
        if let Some(adapter) = fields.adapter {
            payload.insert("adapter".into(), json!(adapter));
        }
        if let Some(model) = fields.model {
            payload.insert("model".into(), json!(model));
        }
        if let Some(profile) = fields.profile_id {
            payload.insert("profileId".into(), json!(profile));
        }
        payload.insert("attachments".into(), attachments::payload(images));
        Ok(Value::Object(payload))
    }
}

/// The new workstream in `task.create`'s result.
pub fn created_workstream(result: Option<&Value>) -> Option<String> {
    result?
        .get("workstreamId")?
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HarnessInstance, HarnessModel, HarnessProfile, HarnessUsage, ModelCatalog};
    use crate::harness::{InstanceChoice, HARNESS_DEFAULT_MODEL};

    fn harness(adapter: &str, profiles: &[&str]) -> Harness {
        Harness {
            id: format!("{adapter}-id"),
            name: format!("{adapter} name"),
            status: "ready".into(),
            version: Some("1.2".into()),
            adapter: Some(adapter.into()),
            instances: profiles
                .iter()
                .map(|p| HarnessInstance {
                    profile_id: Some((*p).into()),
                    usage: HarnessUsage {
                        plan: Some("Max".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
            profiles: profiles
                .iter()
                .map(|p| HarnessProfile {
                    id: (*p).into(),
                    name: format!("{p} account"),
                    file_count: 3,
                    credentials: Vec::new(),
                    ..Default::default()
                })
                .collect(),
            models: Some(ModelCatalog {
                status: "ok".into(),
                models: vec![HarnessModel {
                    id: "opus".into(),
                    label: "Opus".into(),
                    default: true,
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn project(id: &str, configuration: Value, repos: &[&str]) -> Project {
        Project {
            id: id.into(),
            name: id.to_uppercase(),
            configuration: configuration.as_object().cloned().unwrap_or_default(),
            repositories: repos
                .iter()
                .map(|r| Repository {
                    id: (*r).into(),
                    name: (*r).into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn context<'a>(fleet: &'a [Harness], resolved: &'a Resolved) -> PickerContext<'a> {
        PickerContext {
            harnesses: fleet,
            runtimes: &[],
            policy: &resolved.policy,
            spec: &resolved.spec,
            now: 0,
        }
    }

    #[test]
    fn the_allowed_hint_names_the_projects_harnesses() {
        let fleet = vec![harness("claude", &[]), harness("opencode", &[])];
        assert_eq!(allowed_hint(&fleet, &HarnessPolicy::default()), None);
        let narrowed = HarnessPolicy {
            allowed: Some(vec!["opencode".into(), "gone".into()]),
            ..Default::default()
        };
        assert_eq!(
            allowed_hint(&fleet, &narrowed).unwrap(),
            "Allowed by this project: opencode name, gone."
        );
        let none = HarnessPolicy {
            allowed: Some(Vec::new()),
            ..Default::default()
        };
        assert!(allowed_hint(&fleet, &none)
            .unwrap()
            .starts_with("This project has no harness"));
    }

    #[test]
    fn the_draft_starts_on_the_open_project_and_its_defaults() {
        let fleet = vec![harness("claude", &["work", "home"])];
        let projects = vec![
            project("a", json!({}), &["web"]),
            project(
                "b",
                json!({ "defaultHarness": "claude", "harnessAccounts": { "claude": "work" }, "harnessModels": { "claude": "claude/opus" } }),
                &["api", "cli"],
            ),
        ];
        let draft = TaskDraft::new(&projects, Some("b"));
        let resolved = draft.resolve(&projects);
        let ctx = context(&fleet, &resolved);
        let selection = draft.selection(&ctx);
        assert_eq!(
            selection.choice,
            InstanceChoice::Instance("claude:work".into())
        );
        assert_eq!(selection.model, "opus");
        assert_eq!(resolved.repo.unwrap().id, "api");
        // The pinned account is the only claude row: no ambient option.
        let view = selection.view(&ctx);
        assert_eq!(
            view.instance_labels,
            [
                "Auto — route to a detected harness",
                "claude name · work account — Max",
                "claude name · home account — Max",
                "Scripted (deterministic, no LLM)"
            ]
        );

        let fallback = TaskDraft::new(&projects, Some("missing"));
        assert_eq!(fallback.project_id, "a");
        let resolved = fallback.resolve(&projects);
        let ctx = context(&fleet, &resolved);
        assert_eq!(fallback.selection(&ctx).choice, InstanceChoice::Default);
    }

    #[test]
    fn a_new_project_starts_from_its_own_default() {
        let fleet = vec![harness("claude", &["work"])];
        let projects = vec![
            project("a", json!({}), &["web"]),
            project("b", json!({}), &[]),
        ];
        let mut draft = TaskDraft::new(&projects, Some("a"));
        draft.set_selection(HarnessSelection::new(
            InstanceChoice::Instance("claude:work".into()),
            "opus",
        ));
        draft.set_project("b".into());
        let other = draft.resolve(&projects);
        assert_eq!(
            draft.selection(&context(&fleet, &other)).choice,
            InstanceChoice::Default
        );
        assert!(other.needs_repository());
        assert!(other.repo.is_none());
    }

    #[test]
    fn an_unsupported_model_blocks_the_start() {
        let fleet = vec![harness("claude", &[])];
        let projects = vec![project(
            "a",
            json!({ "defaultHarness": "claude", "harnessModels": { "claude": "sonnet-3" } }),
            &["web"],
        )];
        let draft = TaskDraft::new(&projects, None);
        let resolved = draft.resolve(&projects);
        let ctx = context(&fleet, &resolved);
        let selection = draft.selection(&ctx);
        let blocked = selection.blocking_error(&ctx).unwrap();
        assert!(blocked.starts_with("\"sonnet-3\" is not currently reported by claude."));
        assert_eq!(
            resolved.payload("T", "", Risk::Low, &[], &selection, &ctx),
            Err(blocked)
        );
    }

    #[test]
    fn the_payload_is_the_web_task_create() {
        let fleet = vec![harness("claude", &["work"])];
        let projects = vec![project("a", json!({}), &["web", "api"])];
        let mut draft = TaskDraft::new(&projects, None);
        let resolved = draft.resolve(&projects);
        let ctx_auto = context(&fleet, &resolved);
        let auto = draft.selection(&ctx_auto);
        assert_eq!(
            resolved.payload(" ", "", Risk::Low, &[], &auto, &ctx_auto),
            Err(TITLE_REQUIRED.into())
        );
        let image = Attachment {
            name: "a.png".into(),
            mime_type: "image/png".into(),
            bytes: b"foo".to_vec(),
        };
        assert_eq!(
            resolved
                .payload(
                    " Fix it ",
                    " Because ",
                    Risk::High,
                    &[image],
                    &auto,
                    &ctx_auto
                )
                .unwrap(),
            json!({
                "projectId": "a", "repoId": "web", "title": "Fix it", "objective": "Because",
                "risk": "high",
                "attachments": [{ "name": "a.png", "mimeType": "image/png", "data": "Zm9v" }]
            })
        );

        draft.repo_id = "api".into();
        let resolved = draft.resolve(&projects);
        let ctx = context(&fleet, &resolved);
        let mut selection = draft.selection(&ctx);
        selection.choose(InstanceChoice::Instance("claude:work".into()), &ctx);
        let payload = resolved
            .payload("T", "", Risk::Low, &[], &selection, &ctx)
            .unwrap();
        assert_eq!(payload["repoId"], "api");
        assert_eq!(payload["adapter"], "claude");
        assert!(
            payload.get("model").is_none(),
            "an unset model is omitted so routing can choose it"
        );
        assert_eq!(payload["profileId"], "work");

        selection.choose_model(HARNESS_DEFAULT_MODEL);
        let explicit = resolved
            .payload("T", "", Risk::Low, &[], &selection, &ctx)
            .unwrap();
        assert_eq!(explicit["model"], "default");

        selection.choose(InstanceChoice::Instance("claude".into()), &ctx);
        let ambient = resolved
            .payload("T", "", Risk::Low, &[], &selection, &ctx)
            .unwrap();
        assert!(ambient.get("profileId").is_none());

        selection.choose(InstanceChoice::Scripted, &ctx);
        let scripted = resolved
            .payload("T", "", Risk::Low, &[], &selection, &ctx)
            .unwrap();
        assert_eq!(scripted["adapter"], "scripted");
        assert!(scripted.get("model").is_none());
        assert!(scripted.get("profileId").is_none());

        assert_eq!(
            created_workstream(Some(&json!({ "workstreamId": "ws_1" }))),
            Some("ws_1".into())
        );
        assert_eq!(created_workstream(None), None);
    }
}
