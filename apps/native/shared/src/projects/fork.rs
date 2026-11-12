//! "Continue in new workstream" (`DetailPane.tsx`): when it is offered, the
//! dialog's wording, its harness-instance choice and model, and the
//! `workstream.forkTranscript` payload.

use super::harness::{model_support, HarnessPolicy, ModelSupport, HARNESS_DEFAULT_MODEL};
use super::instances::{
    harness_instance_key, harness_instance_label, harness_instance_options, HarnessInstanceOption,
};
use super::new_task::{usage_summary, SCRIPTED};
use crate::api::{Harness, Run, Workstream};
use serde_json::{json, Map, Value};

pub const BUTTON: &str = "Continue in new workstream";
pub const BUTTON_TITLE: &str = "Start a new workstream seeded with this workstream's transcript — use it when the harness session can no longer be resumed.";
pub const TITLE: &str = "Continue in a new workstream";
pub const NOTE: &str = "This workstream is closed and a new one opens with its transcript as the starting brief. Pick a different harness or model if that is what failed.";
pub const STOPPED_TITLE: &str = "This run stopped.";
pub const STOPPED_BODY: &str = "If the harness session cannot be resumed, continue in a new workstream seeded with this one's transcript.";
pub const FALLBACK_ERROR: &str = "Could not start a new workstream from this transcript.";
pub const SCRIPTED_LABEL: &str = "Scripted (deterministic)";

/// The header button: any workstream whose run is not active and that is not archived.
pub fn offered(ws: &Workstream) -> bool {
    !ws.archived && !ws.latest_run.as_ref().is_some_and(Run::is_active)
}

/// The "This run stopped." banner: the latest run failed or stalled.
pub fn stopped(ws: &Workstream) -> bool {
    !ws.archived
        && ws
            .latest_run
            .as_ref()
            .is_some_and(|run| matches!(run.status.as_str(), "failed" | "stalled"))
}

/// The run's harness, else the imported session's.
pub fn session_adapter(ws: &Workstream) -> Option<&str> {
    ws.latest_run
        .as_ref()
        .map(|run| run.adapter.as_str())
        .or_else(|| ws.imported_session.as_ref()?.adapter.as_deref())
        .filter(|a| !a.is_empty())
}

pub fn session_model(ws: &Workstream) -> Option<&str> {
    ws.latest_run
        .as_ref()
        .and_then(|run| run.model.as_deref())
        .or_else(|| ws.imported_session.as_ref()?.model.as_deref())
}

/// What the Harness select can hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForkChoice {
    /// Whatever the last run used: no adapter or profile is sent.
    Same,
    /// A harness instance, by `harnessInstanceKey`.
    Instance(String),
    Scripted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkOption {
    pub choice: ForkChoice,
    pub label: String,
}

/// "Same as this run (Claude Code · work)" when the run names its account,
/// else "Same as this run (claude)".
pub fn same_label(ws: &Workstream, harnesses: &[Harness]) -> String {
    let Some(adapter) = session_adapter(ws) else {
        return "Same as this run".to_owned();
    };
    let identified = ws
        .latest_run
        .as_ref()
        .and_then(|run| run.profile_id.as_ref())
        .and_then(|profile| {
            let key = harness_instance_key(adapter, profile.as_deref());
            harness_instance_options(harnesses, &HarnessPolicy::default())
                .into_iter()
                .find(|o| o.key == key)
        });
    match identified {
        Some(option) => format!("Same as this run ({})", harness_instance_label(&option)),
        None => format!("Same as this run ({adapter})"),
    }
}

fn instance_label(option: &HarnessInstanceOption) -> String {
    let label = harness_instance_label(option);
    match option.usage.as_ref().map(usage_summary) {
        Some(summary) if !summary.is_empty() => format!("{label} — {summary}"),
        _ => label,
    }
}

/// The dialog's state: the choice and the model typed against its harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkDraft {
    pub workstream_id: String,
    pub choice: ForkChoice,
    pub model: String,
    session_adapter: String,
}

impl ForkDraft {
    /// Opens on the run's harness and model, as the web does.
    pub fn new(ws: &Workstream) -> Self {
        Self {
            workstream_id: ws.id.clone(),
            choice: ForkChoice::Same,
            model: session_model(ws)
                .filter(|m| !m.is_empty())
                .unwrap_or(HARNESS_DEFAULT_MODEL)
                .to_owned(),
            session_adapter: session_adapter(ws).unwrap_or_default().to_owned(),
        }
    }

    /// The model belongs to the previous harness, so it resets to the default.
    pub fn choose(&mut self, choice: ForkChoice) {
        if choice != self.choice {
            self.choice = choice;
            self.model = HARNESS_DEFAULT_MODEL.to_owned();
        }
    }

    pub fn choose_model(&mut self, model: &str) {
        self.model = model.to_owned();
    }

    /// The Harness select: the run's account, every instance, then Scripted.
    pub fn options(
        &self,
        ws: &Workstream,
        harnesses: &[Harness],
        policy: &HarnessPolicy,
    ) -> Vec<ForkOption> {
        let mut options = vec![ForkOption {
            choice: ForkChoice::Same,
            label: same_label(ws, harnesses),
        }];
        options.extend(
            harness_instance_options(harnesses, policy)
                .iter()
                .map(|o| ForkOption {
                    choice: ForkChoice::Instance(o.key.clone()),
                    label: instance_label(o),
                }),
        );
        options.push(ForkOption {
            choice: ForkChoice::Scripted,
            label: SCRIPTED_LABEL.to_owned(),
        });
        options
    }

    fn instance(
        &self,
        harnesses: &[Harness],
        policy: &HarnessPolicy,
    ) -> Option<HarnessInstanceOption> {
        let ForkChoice::Instance(key) = &self.choice else {
            return None;
        };
        harness_instance_options(harnesses, policy)
            .into_iter()
            .find(|o| &o.key == key)
    }

    /// The harness the model belongs to; empty when the run had none.
    pub fn adapter(&self, harnesses: &[Harness], policy: &HarnessPolicy) -> String {
        match &self.choice {
            ForkChoice::Same => self.session_adapter.clone(),
            ForkChoice::Scripted => SCRIPTED.to_owned(),
            ForkChoice::Instance(key) => self
                .instance(harnesses, policy)
                .map(|o| o.adapter)
                .unwrap_or_else(|| key.split(':').next().unwrap_or_default().to_owned()),
        }
    }

    pub fn harness<'a>(
        &self,
        harnesses: &'a [Harness],
        policy: &HarnessPolicy,
    ) -> Option<&'a Harness> {
        let adapter = self.adapter(harnesses, policy);
        harnesses
            .iter()
            .find(|h| !adapter.is_empty() && h.adapter.as_deref() == Some(adapter.as_str()))
    }

    /// The reason Continue is blocked: the live list rejects the model.
    pub fn model_blocked(&self, harnesses: &[Harness], policy: &HarnessPolicy) -> Option<String> {
        let adapter = self.adapter(harnesses, policy);
        if adapter.is_empty() || self.model.is_empty() {
            return None;
        }
        let catalog = self
            .harness(harnesses, policy)
            .and_then(|h| h.models.as_ref());
        match model_support(&adapter, &self.model, catalog) {
            ModelSupport::Unsupported(message) => Some(message),
            _ => None,
        }
    }

    /// `workstream.forkTranscript`, or the sentence the web shows instead.
    pub fn payload(&self, harnesses: &[Harness], policy: &HarnessPolicy) -> Result<Value, String> {
        if let Some(message) = self.model_blocked(harnesses, policy) {
            return Err(message);
        }
        let adapter = self.adapter(harnesses, policy);
        let mut payload = Map::new();
        payload.insert("workstreamId".into(), json!(self.workstream_id));
        payload.insert("archiveSource".into(), json!(true));
        match &self.choice {
            ForkChoice::Same => {}
            ForkChoice::Scripted => {
                payload.insert("adapter".into(), json!(SCRIPTED));
                payload.insert("profileId".into(), json!(""));
            }
            ForkChoice::Instance(_) => {
                let Some(option) = self.instance(harnesses, policy) else {
                    return Err("That account is no longer available. Choose another.".to_owned());
                };
                payload.insert("adapter".into(), json!(option.adapter));
                payload.insert(
                    "profileId".into(),
                    json!(option.profile_id.unwrap_or_default()),
                );
            }
        }
        // The default sentinel is qualified so the server keeps it instead of
        // reading it as a model belonging to another harness.
        let model = if self.model == HARNESS_DEFAULT_MODEL && !adapter.is_empty() {
            format!("{adapter}/{HARNESS_DEFAULT_MODEL}")
        } else {
            self.model.trim().to_owned()
        };
        if !model.is_empty() {
            payload.insert("model".into(), json!(model));
        }
        Ok(Value::Object(payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HarnessInstance, HarnessModel, HarnessProfile, HarnessUsage, ModelCatalog};

    fn claude() -> Harness {
        Harness {
            id: "claude".into(),
            name: "Claude Code".into(),
            status: "ready".into(),
            adapter: Some("claude".into()),
            profiles: vec![HarnessProfile {
                id: "prof_work".into(),
                name: "work".into(),
                file_count: 3,
            }],
            instances: vec![
                HarnessInstance {
                    account: Some("sjaak@kadima.tech".into()),
                    config_path: Some("~/.claude-work".into()),
                    profile_id: Some("prof_work".into()),
                    usage: HarnessUsage {
                        status: "ok".into(),
                        plan: Some("Claude Max".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                HarnessInstance {
                    account: Some("me@example.com".into()),
                    ..Default::default()
                },
            ],
            models: Some(ModelCatalog {
                status: "ok".into(),
                models: vec![HarnessModel {
                    id: "opus".into(),
                    label: "Opus".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn workstream(status: &str, profile: Option<Option<&str>>) -> Workstream {
        Workstream {
            id: "ws_1".into(),
            latest_run: Some(Run {
                status: status.into(),
                adapter: "claude".into(),
                model: Some("opus".into()),
                profile_id: profile.map(|p| p.map(str::to_owned)),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn policy() -> HarnessPolicy {
        HarnessPolicy::default()
    }

    #[test]
    fn offered_unless_the_run_is_active_or_the_workstream_archived() {
        assert!(offered(&workstream("completed", None)));
        assert!(offered(&Workstream::default()));
        for active in ["running", "leased", "queued", "pending_approval"] {
            assert!(!offered(&workstream(active, None)));
        }
        let archived = Workstream {
            archived: true,
            ..workstream("failed", None)
        };
        assert!(!offered(&archived));
        assert!(!stopped(&archived));
        assert!(stopped(&workstream("failed", None)));
        assert!(stopped(&workstream("stalled", None)));
        assert!(!stopped(&workstream("completed", None)));
    }

    #[test]
    fn the_options_are_the_run_then_each_instance_then_scripted() {
        let ws = workstream("failed", Some(Some("prof_work")));
        let draft = ForkDraft::new(&ws);
        let labels: Vec<String> = draft
            .options(&ws, &[claude()], &policy())
            .into_iter()
            .map(|o| o.label)
            .collect();
        assert_eq!(
            labels,
            [
                "Same as this run (Claude Code · sjaak@kadima.tech)",
                "Claude Code · sjaak@kadima.tech — Claude Max",
                "Claude Code · me@example.com",
                "Scripted (deterministic)",
            ]
        );
    }

    #[test]
    fn the_run_is_named_by_adapter_when_its_account_is_unknown() {
        assert_eq!(
            same_label(&workstream("failed", None), &[claude()]),
            "Same as this run (claude)"
        );
        assert_eq!(
            same_label(&workstream("failed", Some(None)), &[claude()]),
            "Same as this run (Claude Code · me@example.com)"
        );
        assert_eq!(
            same_label(&workstream("failed", Some(Some("gone"))), &[claude()]),
            "Same as this run (claude)"
        );
        assert_eq!(same_label(&Workstream::default(), &[]), "Same as this run");
    }

    #[test]
    fn same_as_this_run_sends_neither_adapter_nor_profile() {
        let ws = workstream("failed", None);
        let draft = ForkDraft::new(&ws);
        assert_eq!(
            draft.payload(&[claude()], &policy()).unwrap(),
            json!({"workstreamId": "ws_1", "archiveSource": true, "model": "opus"})
        );
    }

    #[test]
    fn an_instance_sends_its_adapter_and_profile_and_resets_the_model() {
        let ws = workstream("failed", None);
        let mut draft = ForkDraft::new(&ws);
        draft.choose(ForkChoice::Instance("claude:prof_work".into()));
        assert_eq!(draft.model, HARNESS_DEFAULT_MODEL);
        assert_eq!(
            draft.payload(&[claude()], &policy()).unwrap(),
            json!({
                "workstreamId": "ws_1",
                "archiveSource": true,
                "adapter": "claude",
                "profileId": "prof_work",
                "model": "claude/default",
            })
        );
        draft.choose(ForkChoice::Instance("claude".into()));
        let payload = draft.payload(&[claude()], &policy()).unwrap();
        assert_eq!(payload["profileId"], json!(""));
    }

    #[test]
    fn scripted_sends_the_scripted_adapter_on_the_ambient_config() {
        let ws = workstream("failed", None);
        let mut draft = ForkDraft::new(&ws);
        draft.choose(ForkChoice::Scripted);
        assert_eq!(
            draft.payload(&[claude()], &policy()).unwrap(),
            json!({
                "workstreamId": "ws_1",
                "archiveSource": true,
                "adapter": "scripted",
                "profileId": "",
                "model": "scripted/default",
            })
        );
    }

    #[test]
    fn an_unsupported_model_blocks_continue() {
        let ws = workstream("failed", None);
        let mut draft = ForkDraft::new(&ws);
        draft.choose_model("haiku-1");
        assert!(draft.model_blocked(&[claude()], &policy()).is_some());
        assert!(draft.payload(&[claude()], &policy()).is_err());
        draft.choose_model("opus");
        assert!(draft.model_blocked(&[claude()], &policy()).is_none());
    }

    #[test]
    fn a_runs_profile_id_tells_missing_from_ambient() {
        let parse = |value: Value| serde_json::from_value::<Run>(value).unwrap().profile_id;
        assert_eq!(parse(json!({"adapter": "claude"})), None);
        assert_eq!(parse(json!({"profileId": null})), Some(None));
        assert_eq!(
            parse(json!({"profileId": "prof_work"})),
            Some(Some("prof_work".to_owned()))
        );
    }

    #[test]
    fn a_run_without_a_model_opens_on_the_harness_default() {
        let ws = Workstream {
            latest_run: Some(Run {
                adapter: "claude".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(ForkDraft::new(&ws).model, HARNESS_DEFAULT_MODEL);
    }
}
