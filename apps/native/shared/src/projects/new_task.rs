//! The New task dialog's choices, defaults, validation and `task.create`
//! payload (`apps/web/src/components/NewTaskDialog.tsx`), with the model
//! picker's options and status lines (`ModelPicker.tsx`) and the account
//! usage summary (`usageSummary` in `HarnessUsage.tsx`).

use super::harness::{
    model_support, normalize_model, ready_harnesses, HarnessPolicy, ModelOption, ModelSupport,
    HARNESS_DEFAULT_MODEL,
};
use crate::api::{Harness, HarnessUsage, ModelCatalog, Project, Repository, UsageWindow};
use crate::attachments::{self, Attachment};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

pub const AUTO: &str = "auto";
pub const SCRIPTED: &str = "scripted";

pub const TITLE_REQUIRED: &str = "A title is required.";
pub const AUTO_HINT: &str = "Auto-routing chooses the harness when the task starts, then asks Jev to pick a model from that harness's live list. If Jev is unavailable, the harness default is used and the fallback is recorded.";
pub const SCRIPTED_HINT: &str = "The scripted adapter is deterministic and does not use a model.";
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessOption {
    pub value: String,
    pub label: String,
}

/// `harnessOptions`: Auto, the detected harnesses the project allows, then
/// the deterministic adapter, which stays available for diagnostics.
pub fn harness_options(harnesses: &[Harness], policy: &HarnessPolicy) -> Vec<HarnessOption> {
    let mut options = vec![HarnessOption {
        value: AUTO.to_owned(),
        label: "Auto — route to a detected harness".to_owned(),
    }];
    for harness in ready_harnesses(harnesses) {
        let adapter = harness.adapter.clone().unwrap_or_default();
        if policy
            .allowed
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&adapter))
        {
            continue;
        }
        let version = harness
            .version
            .as_ref()
            .map(|v| format!(" v{v}"))
            .unwrap_or_default();
        options.push(HarnessOption {
            value: adapter,
            label: format!("{}{version}", harness.name),
        });
    }
    options.push(HarnessOption {
        value: SCRIPTED.to_owned(),
        label: "Scripted (deterministic, no LLM)".to_owned(),
    });
    options
}

pub fn preferred_harness(options: &[HarnessOption], policy: &HarnessPolicy) -> String {
    match &policy.default_harness {
        Some(default) if options.iter().any(|o| &o.value == default) => default.clone(),
        _ => AUTO.to_owned(),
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

fn short_label(window: &UsageWindow) -> String {
    let seconds = window.window_seconds;
    let key = window.key.as_str();
    if key == "five_hour" {
        return "5h".into();
    }
    if key == "primary" {
        return match seconds {
            None => "5h".into(),
            Some(s) if s >= 6. * 86400. => "wk".into(),
            Some(s) if s <= 6. * 3600. => format!("{}h", (s / 3600.).round().max(1.)),
            Some(_) => "now".into(),
        };
    }
    if key == "seven_day" || key == "secondary" {
        return "wk".into();
    }
    if key.contains("opus") {
        return "opus".into();
    }
    if key.contains("sonnet") {
        return "sonnet".into();
    }
    if key == "extra_usage" {
        return "extra".into();
    }
    if key == "credits" || key.starts_with("balance") {
        return "bal".into();
    }
    match seconds {
        Some(s) if s >= 6. * 86400. => "wk".into(),
        Some(s) if s <= 6. * 3600. => "5h".into(),
        _ => window
            .label
            .chars()
            .take(4)
            .collect::<String>()
            .to_lowercase(),
    }
}

fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        return format!("{value}");
    }
    let text = format!("{value:.1}");
    text.strip_suffix(".0").map(str::to_owned).unwrap_or(text)
}

fn usage_value(window: &UsageWindow) -> String {
    let unit = window
        .unit
        .as_ref()
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    if window.unlimited {
        "unlimited".into()
    } else if let Some(used) = window.used_percent {
        format!("{}%", used.round())
    } else if let Some(remaining) = window.remaining {
        format!("{}{unit}", number(remaining))
    } else if let Some(limit) = window.limit {
        format!("{}{unit}", number(limit))
    } else {
        "—".into()
    }
}

/// `usageSummary`: the plan, then up to two meters.
pub fn usage_summary(usage: &HarnessUsage) -> String {
    usage
        .plan_label()
        .map(str::to_owned)
        .into_iter()
        .chain(
            usage
                .windows
                .iter()
                .take(2)
                .map(|w| format!("{} {}", short_label(w), usage_value(w))),
        )
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// How a model status line reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteTone {
    Error,
    Warn,
    Dim,
}

/// The dialog's own state: everything else is derived per render.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskDraft {
    pub project_id: String,
    pub repo_id: String,
    pub harness: String,
    pub risk: Risk,
    /// The account picked for one project+harness pair.
    profile_selection: Option<(String, String)>,
    /// The model picked per project+harness, so switching back restores it.
    model_selections: BTreeMap<String, String>,
}

impl TaskDraft {
    /// The open project when it exists, else the first one.
    pub fn new(projects: &[Project], harnesses: &[Harness], focused: Option<&str>) -> Self {
        let project = focused
            .and_then(|id| projects.iter().find(|p| p.id == id))
            .or(projects.first());
        let policy = project
            .map(|p| HarnessPolicy::read(&p.configuration))
            .unwrap_or_default();
        Self {
            project_id: project.map(|p| p.id.clone()).unwrap_or_default(),
            harness: preferred_harness(&harness_options(harnesses, &policy), &policy),
            ..Default::default()
        }
    }

    pub fn resolve<'a>(&self, projects: &'a [Project], harnesses: &'a [Harness]) -> Resolved<'a> {
        let project = projects.iter().find(|p| p.id == self.project_id);
        let policy = project
            .map(|p| HarnessPolicy::read(&p.configuration))
            .unwrap_or_default();
        let options = harness_options(harnesses, &policy);
        let harness = if options.iter().any(|o| o.value == self.harness) {
            self.harness.clone()
        } else {
            preferred_harness(&options, &policy)
        };
        let harness_view = (harness != AUTO)
            .then(|| {
                harnesses
                    .iter()
                    .find(|h| h.adapter.as_deref() == Some(harness.as_str()))
            })
            .flatten();
        let profile_key = format!("{}\u{0}{harness}", self.project_id);
        let concrete = harness != AUTO && harness != SCRIPTED;
        // An unset project model stays unset so it can be routed (Jev first,
        // then the harness default). Copying the default sentinel here would
        // make every concrete-harness task bypass automatic routing.
        let project_model = if concrete {
            policy
                .models
                .get(&harness)
                .and_then(|m| normalize_model(m, &harness))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let model = self
            .model_selections
            .get(&format!("model:{profile_key}"))
            .cloned()
            .unwrap_or(project_model);
        let profiles = harness_view.map_or(&[][..], |h| h.profiles.as_slice());
        let has_profile = |id: &str| profiles.iter().any(|p| p.id == id);
        let project_profile = match policy.accounts.get(&harness) {
            Some(assigned) if harness != AUTO && has_profile(assigned) => assigned.clone(),
            _ => String::new(),
        };
        let profile = match &self.profile_selection {
            Some((key, value)) if *key == profile_key => {
                if value.is_empty() || has_profile(value) {
                    value.clone()
                } else {
                    String::new()
                }
            }
            _ => project_profile.clone(),
        };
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
            options,
            harness,
            harness_view,
            profile_key,
            model,
            project_profile,
            profile,
            repositories,
            repo,
        }
    }

    pub fn choose_model(&mut self, resolved: &Resolved, value: &str) {
        self.model_selections
            .insert(format!("model:{}", resolved.profile_key), value.to_owned());
    }

    pub fn choose_profile(&mut self, resolved: &Resolved, value: &str) {
        self.profile_selection = Some((resolved.profile_key.clone(), value.to_owned()));
    }
}

/// The dialog as it renders: the draft applied to the current snapshot.
#[derive(Debug, Clone)]
pub struct Resolved<'a> {
    pub project: Option<&'a Project>,
    pub project_id: String,
    pub policy: HarnessPolicy,
    pub options: Vec<HarnessOption>,
    /// Falls back to the project's default when the draft's is not offered.
    pub harness: String,
    pub harness_view: Option<&'a Harness>,
    profile_key: String,
    pub model: String,
    pub project_profile: String,
    pub profile: String,
    pub repositories: &'a [Repository],
    pub repo: Option<&'a Repository>,
}

impl Resolved<'_> {
    /// A harness that takes a model (not Auto, not Scripted).
    pub fn concrete(&self) -> bool {
        self.harness != AUTO && self.harness != SCRIPTED
    }

    pub fn catalog(&self) -> Option<&ModelCatalog> {
        self.harness_view.and_then(|h| h.models.as_ref())
    }

    pub fn model_support(&self) -> Option<ModelSupport> {
        (self.concrete() && !self.model.is_empty())
            .then(|| model_support(&self.harness, &self.model, self.catalog()))
    }

    /// The reason the model cannot start, when the live list rejects it.
    pub fn model_blocked(&self) -> Option<String> {
        match self.model_support()? {
            ModelSupport::Unsupported(message) => Some(message),
            _ => None,
        }
    }

    /// `ModelPicker` without "not set": the select's options in its order.
    pub fn model_options(&self) -> Vec<ModelOption> {
        picker_options(&self.harness, self.catalog(), &self.model)
    }

    /// The select's current value.
    pub fn model_value(&self) -> String {
        normalize_model(&self.model, &self.harness).unwrap_or_default()
    }

    /// `ModelCatalogStatus`: the choice's problem, then the list's state.
    pub fn model_notes(&self) -> Vec<(NoteTone, String)> {
        picker_notes(&self.harness, self.harness_view, &self.model)
    }

    /// "Retry" when the list is missing or stale, else "Refresh".
    pub fn refresh_label(&self) -> &'static str {
        picker_refresh_label(self.catalog())
    }

    /// The "Harness config" select: ambient first, then each imported account.
    pub fn profile_options(&self) -> Vec<ModelOption> {
        let Some(harness) = self.harness_view else {
            return Vec::new();
        };
        if harness.profiles.is_empty() {
            return Vec::new();
        }
        let mut options = vec![ModelOption {
            value: String::new(),
            label: "Ambient config (whatever is on the machine)".to_owned(),
        }];
        for profile in &harness.profiles {
            let summary = harness
                .instances
                .iter()
                .find(|i| i.profile_id.as_deref() == Some(profile.id.as_str()))
                .map(|i| usage_summary(&i.usage))
                .filter(|s| !s.is_empty())
                .map(|s| format!(" — {s}"))
                .unwrap_or_default();
            options.push(ModelOption {
                value: profile.id.clone(),
                label: format!("{}{summary} ({} files)", profile.name, profile.file_count),
            });
        }
        options
    }

    /// Shown under the account when it is the one the project assigns.
    pub fn profile_hint(&self) -> Option<String> {
        let harness = self.harness_view?;
        (!self.project_profile.is_empty() && self.profile == self.project_profile)
            .then(|| format!("This project assigns this account to {}.", harness.name))
    }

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
    ) -> Result<Value, String> {
        if title.trim().is_empty() {
            return Err(TITLE_REQUIRED.to_owned());
        }
        if let Some(message) = self.model_blocked() {
            return Err(message);
        }
        let mut payload = Map::new();
        payload.insert("projectId".into(), json!(self.project_id));
        if let Some(repo) = self.repo {
            payload.insert("repoId".into(), json!(repo.id));
        }
        payload.insert("title".into(), json!(title.trim()));
        payload.insert("objective".into(), json!(objective.trim()));
        payload.insert("risk".into(), json!(risk.key()));
        if self.harness != AUTO {
            payload.insert("adapter".into(), json!(self.harness));
        }
        if self.concrete() && !self.model.is_empty() {
            payload.insert("model".into(), json!(self.model));
        }
        if !self.profile.is_empty() {
            payload.insert("profileId".into(), json!(self.profile));
        }
        payload.insert("attachments".into(), attachments::payload(images));
        Ok(Value::Object(payload))
    }
}

/// `ModelPicker` without "not set" for one adapter: the select's options in its order.
pub fn picker_options(
    adapter: &str,
    catalog: Option<&ModelCatalog>,
    model: &str,
) -> Vec<ModelOption> {
    let selected = normalize_model(model, adapter).unwrap_or_default();
    let mut options = Vec::new();
    if selected.is_empty() {
        options.push(ModelOption {
            value: String::new(),
            label: "Auto — let routing choose a model".to_owned(),
        });
    }
    if matches!(
        model_support(adapter, model, catalog),
        ModelSupport::Unsupported(_)
    ) {
        options.push(ModelOption {
            value: selected.clone(),
            label: format!("{selected} (unsupported)"),
        });
    }
    options.push(ModelOption {
        value: HARNESS_DEFAULT_MODEL.to_owned(),
        label: format!("Harness default — use the {adapter} configured model"),
    });
    for model in catalog.map_or(&[][..], |c| c.models.as_slice()) {
        let base = if !model.label.is_empty() && model.label != model.id {
            format!("{} ({})", model.label, model.id)
        } else {
            model.id.clone()
        };
        options.push(ModelOption {
            value: model.id.clone(),
            label: if model.default {
                format!("{base} — reported default")
            } else {
                base
            },
        });
    }
    options
}

/// `ModelCatalogStatus` for one adapter: the choice's problem, then the list's state.
pub fn picker_notes(
    adapter: &str,
    harness: Option<&Harness>,
    model: &str,
) -> Vec<(NoteTone, String)> {
    let catalog = harness.and_then(|h| h.models.as_ref());
    let mut notes = Vec::new();
    match model_support(adapter, model, catalog) {
        ModelSupport::Unsupported(message) => notes.push((NoteTone::Error, message)),
        ModelSupport::Unknown(message) => notes.push((NoteTone::Warn, message)),
        _ => {}
    }
    let note = match catalog {
        None => {
            let name = harness.map_or(adapter, |h| h.name.as_str());
            (
                NoteTone::Error,
                format!("Model list unavailable. {name} has not reported a live model list yet."),
            )
        }
        Some(c) if c.status != "ok" && c.models.is_empty() => (
            NoteTone::Error,
            format!(
                "Model list unavailable. {}",
                c.detail
                    .clone()
                    .unwrap_or_else(|| format!("{adapter} could not be queried."))
            ),
        ),
        Some(c) if c.stale && !c.models.is_empty() => (
            NoteTone::Warn,
            format!("Showing the last known list for {adapter}; it may be stale."),
        ),
        Some(c) if c.status == "ok" => (
            NoteTone::Dim,
            format!("{} model{}", c.models.len(), super::plural(c.models.len())),
        ),
        Some(c) => (
            NoteTone::Warn,
            c.detail
                .clone()
                .unwrap_or_else(|| format!("{adapter} did not return a usable model list.")),
        ),
    };
    notes.push(note);
    notes
}

/// "Retry" when the list is missing or stale, else "Refresh".
pub fn picker_refresh_label(catalog: Option<&ModelCatalog>) -> &'static str {
    let retry = catalog.is_none_or(|c| {
        (c.status != "ok" && c.models.is_empty()) || (c.stale && !c.models.is_empty())
    });
    if retry {
        "Retry"
    } else {
        "Refresh"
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
    use crate::api::{HarnessInstance, HarnessModel, HarnessProfile};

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
                })
                .collect(),
            models: Some(ModelCatalog {
                status: "ok".into(),
                models: vec![HarnessModel {
                    id: "opus".into(),
                    label: "Opus".into(),
                    default: true,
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

    #[test]
    fn options_follow_detection_and_the_project_assignment() {
        let mut offline = harness("codex", &[]);
        offline.status = "missing".into();
        let fleet = vec![harness("claude", &[]), offline, harness("opencode", &[])];
        let open = HarnessPolicy::default();
        let values: Vec<String> = harness_options(&fleet, &open)
            .into_iter()
            .map(|o| o.value)
            .collect();
        assert_eq!(values, ["auto", "claude", "opencode", "scripted"]);
        assert_eq!(harness_options(&fleet, &open)[1].label, "claude name v1.2");
        assert_eq!(allowed_hint(&fleet, &open), None);

        let narrowed = HarnessPolicy {
            allowed: Some(vec!["opencode".into(), "gone".into()]),
            default_harness: Some("opencode".into()),
            ..Default::default()
        };
        let options = harness_options(&fleet, &narrowed);
        assert_eq!(options.len(), 3);
        assert_eq!(preferred_harness(&options, &narrowed), "opencode");
        assert_eq!(
            allowed_hint(&fleet, &narrowed).unwrap(),
            "Allowed by this project: opencode name, gone."
        );
        let none = HarnessPolicy {
            allowed: Some(Vec::new()),
            default_harness: Some("claude".into()),
            ..Default::default()
        };
        assert_eq!(
            preferred_harness(&harness_options(&fleet, &none), &none),
            AUTO
        );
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
        let draft = TaskDraft::new(&projects, &fleet, Some("b"));
        assert_eq!(
            (draft.project_id.as_str(), draft.harness.as_str()),
            ("b", "claude")
        );
        let resolved = draft.resolve(&projects, &fleet);
        assert_eq!(resolved.model, "opus");
        assert_eq!(resolved.profile, "work");
        assert_eq!(resolved.repo.unwrap().id, "api");
        assert_eq!(
            resolved.profile_hint().unwrap(),
            "This project assigns this account to claude name."
        );
        assert_eq!(
            resolved.profile_options()[1].label,
            "work account — Max (3 files)"
        );

        let fallback = TaskDraft::new(&projects, &fleet, Some("missing"));
        assert_eq!(
            (fallback.project_id.as_str(), fallback.harness.as_str()),
            ("a", AUTO)
        );
        let auto = fallback.resolve(&projects, &fleet);
        assert!(!auto.concrete());
        assert_eq!(auto.model, "");
        assert!(auto.profile_options().is_empty());
    }

    #[test]
    fn choices_are_remembered_per_project_and_harness() {
        let fleet = vec![harness("claude", &["work"])];
        let projects = vec![
            project("a", json!({}), &["web"]),
            project("b", json!({}), &[]),
        ];
        let mut draft = TaskDraft::new(&projects, &fleet, Some("a"));
        draft.harness = "claude".into();
        let resolved = draft.resolve(&projects, &fleet);
        assert_eq!(resolved.model, "", "an unset model stays unset for routing");
        assert_eq!(resolved.profile, "");
        draft.choose_model(&resolved, "opus");
        draft.choose_profile(&resolved.clone(), "work");
        let picked = draft.resolve(&projects, &fleet);
        assert_eq!(
            (picked.model.as_str(), picked.profile.as_str()),
            ("opus", "work")
        );
        assert_eq!(picked.profile_hint(), None);

        draft.harness = SCRIPTED.into();
        assert_eq!(draft.resolve(&projects, &fleet).model, "");
        draft.harness = "claude".into();
        assert_eq!(draft.resolve(&projects, &fleet).model, "opus");

        draft.project_id = "b".into();
        let other = draft.resolve(&projects, &fleet);
        assert_eq!((other.model.as_str(), other.profile.as_str()), ("", ""));
        assert!(other.needs_repository());
        assert!(other.repo.is_none());
    }

    #[test]
    fn an_unsupported_model_is_kept_flagged_and_blocks_the_start() {
        let fleet = vec![harness("claude", &[])];
        let projects = vec![project(
            "a",
            json!({ "harnessModels": { "claude": "sonnet-3" } }),
            &["web"],
        )];
        let mut draft = TaskDraft::new(&projects, &fleet, None);
        draft.harness = "claude".into();
        let resolved = draft.resolve(&projects, &fleet);
        let blocked = resolved.model_blocked().unwrap();
        assert!(blocked.starts_with("\"sonnet-3\" is not currently reported by claude."));
        let labels: Vec<String> = resolved
            .model_options()
            .into_iter()
            .map(|o| o.label)
            .collect();
        assert_eq!(
            labels,
            [
                "sonnet-3 (unsupported)",
                "Harness default — use the claude configured model",
                "Opus (opus) — reported default"
            ]
        );
        assert_eq!(
            resolved.model_notes()[0],
            (NoteTone::Error, blocked.clone())
        );
        assert_eq!(resolved.payload("T", "", Risk::Low, &[]), Err(blocked));
        assert_eq!(resolved.refresh_label(), "Refresh");
        assert_eq!(
            resolved.model_notes()[1],
            (NoteTone::Dim, "1 model".to_owned())
        );
    }

    #[test]
    fn a_harness_without_a_list_reads_unavailable() {
        let mut silent = harness("claude", &[]);
        silent.models = None;
        let fleet = vec![silent];
        let projects = vec![project("a", json!({}), &["web"])];
        let mut draft = TaskDraft::new(&projects, &fleet, None);
        draft.harness = "claude".into();
        let resolved = draft.resolve(&projects, &fleet);
        assert_eq!(
            resolved.model_notes(),
            [(
                NoteTone::Error,
                "Model list unavailable. claude name has not reported a live model list yet."
                    .to_owned()
            )]
        );
        assert_eq!(resolved.refresh_label(), "Retry");
    }

    #[test]
    fn the_payload_is_the_web_task_create() {
        let fleet = vec![harness("claude", &["work"])];
        let projects = vec![project("a", json!({}), &["web", "api"])];
        let mut draft = TaskDraft::new(&projects, &fleet, None);
        let auto = draft.resolve(&projects, &fleet);
        assert_eq!(
            auto.payload(" ", "", Risk::Low, &[]),
            Err(TITLE_REQUIRED.into())
        );
        let image = Attachment {
            name: "a.png".into(),
            mime_type: "image/png".into(),
            bytes: b"foo".to_vec(),
        };
        assert_eq!(
            auto.payload(" Fix it ", " Because ", Risk::High, &[image])
                .unwrap(),
            json!({
                "projectId": "a", "repoId": "web", "title": "Fix it", "objective": "Because",
                "risk": "high",
                "attachments": [{ "name": "a.png", "mimeType": "image/png", "data": "Zm9v" }]
            })
        );

        draft.repo_id = "api".into();
        draft.harness = "claude".into();
        let resolved = draft.resolve(&projects, &fleet);
        draft.choose_profile(&resolved, "work");
        let payload = draft
            .resolve(&projects, &fleet)
            .payload("T", "", Risk::Low, &[])
            .unwrap();
        assert_eq!(payload["repoId"], "api");
        assert_eq!(payload["adapter"], "claude");
        assert!(
            payload.get("model").is_none(),
            "an unset model is omitted so routing can choose it"
        );
        assert_eq!(payload["profileId"], "work");

        // The explicit harness-default sentinel is a real choice and is sent.
        draft.choose_model(&resolved, HARNESS_DEFAULT_MODEL);
        let explicit_default = draft
            .resolve(&projects, &fleet)
            .payload("T", "", Risk::Low, &[])
            .unwrap();
        assert_eq!(explicit_default["model"], "default");

        draft.harness = SCRIPTED.into();
        let scripted = draft
            .resolve(&projects, &fleet)
            .payload("T", "", Risk::Low, &[])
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

    #[test]
    fn usage_reads_plan_then_two_meters() {
        let window = |key: &str, used: Option<f64>, remaining: Option<f64>| UsageWindow {
            key: key.into(),
            label: key.into(),
            used_percent: used,
            remaining,
            unit: Some("credits".into()),
            ..Default::default()
        };
        let usage = HarnessUsage {
            plan: Some("Max".into()),
            windows: vec![
                window("five_hour", Some(41.6), None),
                window("seven_day", Some(12.), None),
                window("credits", None, Some(3.5)),
            ],
            ..Default::default()
        };
        assert_eq!(usage_summary(&usage), "Max · 5h 42% · wk 12%");
        let balance = HarnessUsage {
            windows: vec![
                window("credits", None, Some(3.0)),
                window("Monthly", None, None),
            ],
            ..Default::default()
        };
        assert_eq!(usage_summary(&balance), "bal 3 credits · mont —");
        assert_eq!(usage_summary(&HarnessUsage::default()), "");
    }
}
