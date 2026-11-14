//! "Continue in new workstream" (`DetailPane.tsx`): when it is offered, the
//! dialog's wording, its instance and model ([`PickerSpec::fork`]) and the
//! `workstream.forkTranscript` payload.

use crate::api::{Harness, Run, Workstream};
use crate::harness::instances::find_instance;
use crate::harness::{
    HarnessSelection, InstanceChoice, PickerContext, PickerSpec, HARNESS_DEFAULT_MODEL,
};
use serde_json::{json, Map, Value};

pub const BUTTON: &str = "Continue in new workstream";
pub const BUTTON_TITLE: &str = "Start a new workstream seeded with this workstream's transcript — use it when the harness session can no longer be resumed.";
pub const TITLE: &str = "Continue in a new workstream";
pub const NOTE: &str = "This workstream is closed and a new one opens with its transcript as the starting brief. Pick a different harness or model if that is what failed.";
pub const STOPPED_TITLE: &str = "This run stopped.";
pub const STOPPED_BODY: &str = "If the harness session cannot be resumed, continue in a new workstream seeded with this one's transcript.";
pub const FALLBACK_ERROR: &str = "Could not start a new workstream from this transcript.";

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
        .and_then(|profile| find_instance(harnesses, adapter, profile.as_deref()));
    match identified {
        Some(option) => format!("Same as this run ({})", option.label()),
        None => format!("Same as this run ({adapter})"),
    }
}

/// The dialog's state: the selection against the run's own instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkDraft {
    pub workstream_id: String,
    pub selection: HarnessSelection,
    session_adapter: String,
}

impl ForkDraft {
    /// Opens on the run's instance and model, as the web does.
    pub fn new(ws: &Workstream) -> Self {
        Self {
            workstream_id: ws.id.clone(),
            selection: HarnessSelection::new(
                InstanceChoice::Default,
                session_model(ws)
                    .filter(|m| !m.is_empty())
                    .unwrap_or(HARNESS_DEFAULT_MODEL),
            ),
            session_adapter: session_adapter(ws).unwrap_or_default().to_owned(),
        }
    }

    pub fn spec(&self, ws: &Workstream, harnesses: &[Harness]) -> PickerSpec {
        PickerSpec::fork(
            same_label(ws, harnesses),
            Some(self.session_adapter.clone()),
        )
    }

    /// `workstream.forkTranscript`, or the sentence the web shows instead.
    /// "Same as this run" sends neither adapter nor profile; an instance
    /// sends its profile, `""` for the ambient config.
    pub fn payload(&self, ctx: &PickerContext) -> Result<Value, String> {
        let fields = self.selection.request(ctx)?;
        let mut payload = Map::new();
        payload.insert("workstreamId".into(), json!(self.workstream_id));
        payload.insert("archiveSource".into(), json!(true));
        if let Some(adapter) = fields.adapter {
            payload.insert("adapter".into(), json!(adapter));
            payload.insert(
                "profileId".into(),
                json!(fields.profile_id.unwrap_or_default()),
            );
        }
        if let Some(model) = fields.model {
            payload.insert("model".into(), json!(model));
        }
        Ok(Value::Object(payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{HarnessInstance, HarnessModel, HarnessProfile, HarnessUsage, ModelCatalog};
    use crate::harness::HarnessPolicy;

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
                credentials: Vec::new(),
                ..Default::default()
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

    fn with_ctx<T>(
        draft: &ForkDraft,
        ws: &Workstream,
        harnesses: &[Harness],
        f: impl FnOnce(&PickerContext) -> T,
    ) -> T {
        let policy = HarnessPolicy::default();
        let spec = draft.spec(ws, harnesses);
        f(&PickerContext {
            harnesses,
            runtimes: &[],
            policy: &policy,
            spec: &spec,
            now: 0,
        })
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
        let labels = with_ctx(&draft, &ws, &[claude()], |ctx| {
            draft.selection.view(ctx).instance_labels
        });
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
            with_ctx(&draft, &ws, &[claude()], |ctx| draft.payload(ctx)).unwrap(),
            json!({"workstreamId": "ws_1", "archiveSource": true, "model": "opus"})
        );
    }

    #[test]
    fn an_instance_sends_its_adapter_and_profile_and_resets_the_model() {
        let ws = workstream("failed", None);
        let mut draft = ForkDraft::new(&ws);
        let fleet = [claude()];
        let payload = with_ctx(&draft.clone(), &ws, &fleet, |ctx| {
            draft
                .selection
                .choose(InstanceChoice::Instance("claude:prof_work".into()), ctx);
            assert_eq!(draft.selection.model, HARNESS_DEFAULT_MODEL);
            draft.payload(ctx)
        });
        assert_eq!(
            payload.unwrap(),
            json!({
                "workstreamId": "ws_1",
                "archiveSource": true,
                "adapter": "claude",
                "profileId": "prof_work",
                "model": "claude/default",
            })
        );
        let payload = with_ctx(&draft.clone(), &ws, &fleet, |ctx| {
            draft
                .selection
                .choose(InstanceChoice::Instance("claude".into()), ctx);
            draft.payload(ctx)
        });
        assert_eq!(payload.unwrap()["profileId"], json!(""));
    }

    #[test]
    fn scripted_sends_the_scripted_adapter_on_the_ambient_config() {
        let ws = workstream("failed", None);
        let mut draft = ForkDraft::new(&ws);
        let payload = with_ctx(&draft.clone(), &ws, &[claude()], |ctx| {
            draft.selection.choose(InstanceChoice::Scripted, ctx);
            draft.payload(ctx)
        });
        assert_eq!(
            payload.unwrap(),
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
        draft.selection.choose_model("haiku-1");
        with_ctx(&draft, &ws, &[claude()], |ctx| {
            assert!(draft.selection.blocking_error(ctx).is_some());
            assert!(draft.payload(ctx).is_err());
        });
        draft.selection.choose_model("opus");
        with_ctx(&draft, &ws, &[claude()], |ctx| {
            assert!(draft.selection.blocking_error(ctx).is_none())
        });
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
        assert_eq!(ForkDraft::new(&ws).selection.model, HARNESS_DEFAULT_MODEL);
    }
}
