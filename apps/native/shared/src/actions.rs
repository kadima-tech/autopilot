use crate::api::{Attention, ChangeRequest, Project, Provider, Workstream};
use autopilot_contracts::discovery::DISCOVERY_CHOICE_ACTION;
use autopilot_contracts::questions::AGENT_QUESTION_ACTION;
use serde_json::{json, Value};

pub use autopilot_contracts::change_request::ChangeRequestReadiness as Readiness;

fn rank(readiness: Readiness) -> u8 {
    match readiness {
        Readiness::Merged => 6,
        Readiness::Conflict | Readiness::Blocked => 5,
        Readiness::Draft => 4,
        Readiness::Unknown => 3,
        Readiness::Ready => 1,
    }
}

pub fn is_draft(change: &ChangeRequest) -> bool {
    readiness(Some(change)) == Readiness::Draft
}

pub fn readiness(change: Option<&ChangeRequest>) -> Readiness {
    match change {
        Some(change) => autopilot_contracts::change_request::readiness_of(
            change.merged,
            change.draft,
            change.mergeable,
            &change.mergeable_state,
        ),
        None => Readiness::Unknown,
    }
}

pub fn most_restrictive<'a>(
    left: Option<&'a ChangeRequest>,
    right: Option<&'a ChangeRequest>,
) -> Option<&'a ChangeRequest> {
    match (left, right) {
        (None, other) | (other, None) => other,
        (Some(l), Some(r)) => {
            if rank(readiness(Some(l))) >= rank(readiness(Some(r))) {
                Some(l)
            } else {
                Some(r)
            }
        }
    }
}

pub fn change_noun(provider: Option<&str>) -> &'static str {
    if provider == Some("gitlab") {
        "merge request"
    } else {
        "pull request"
    }
}

pub fn blocker(change: &ChangeRequest, noun: &str) -> Option<String> {
    autopilot_contracts::change_request::blocker_for(
        readiness(Some(change)),
        &change.provider,
        &change.mergeable_state,
        noun,
    )
}

pub fn change_number(pr_number: Option<i64>, pr_url: Option<&str>) -> Option<i64> {
    autopilot_contracts::change_request::change_request_number(pr_number.map(|n| n as f64), pr_url)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Approve,
    /// A question, which takes one of its options or words, and no plain approval.
    Answer,
    Cancel,
    Retry,
    Merge,
    SyncMerged,
    MarkReady,
    FixConflicts,
    OpenChange,
    ViewCi,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimaryAction {
    pub kind: ActionKind,
    pub label: String,
    pub disabled: bool,
    pub title: Option<String>,
}

fn action(kind: ActionKind, label: impl Into<String>) -> Option<PrimaryAction> {
    Some(PrimaryAction {
        kind,
        label: label.into(),
        disabled: false,
        title: None,
    })
}

fn unavailable(kind: ActionKind, label: impl Into<String>, why: String) -> Option<PrimaryAction> {
    Some(PrimaryAction {
        kind,
        label: label.into(),
        disabled: true,
        title: Some(why),
    })
}

#[derive(Debug, Clone)]
pub struct ActionContext<'a> {
    pub status: &'a str,
    pub archived: bool,
    pub approval: Option<&'a Attention>,
    pub has_failure: bool,
    pub has_run: bool,
    pub has_change_link: bool,
    pub change: Option<&'a ChangeRequest>,
    pub change_error: Option<&'a str>,
    pub noun: &'static str,
    pub has_review_provider: bool,
    pub can_open_change: bool,
    pub made_no_changes: bool,
}

impl<'a> ActionContext<'a> {
    pub fn new(
        ws: &'a Workstream,
        project: Option<&'a Project>,
        providers: &'a [Provider],
        live: Option<&'a ChangeRequest>,
        change_error: Option<&'a str>,
    ) -> Self {
        let repo_provider = ws
            .repo_provider
            .as_deref()
            .or_else(|| project.and_then(|p| p.provider.as_deref()));
        let linked_remote = match &ws.repo_url {
            None => project.is_some_and(|p| p.has_remote),
            Some(url) => url.is_some(),
        };
        let reviewable = linked_remote && repo_provider != Some("local");
        let project_provider = ws.pr_provider.as_deref().or(repo_provider);
        let available: Vec<&Provider> = providers
            .iter()
            .filter(|p| p.available && p.capabilities.change_requests)
            .collect();
        let has_review_provider = reviewable
            && available
                .iter()
                .any(|p| project_provider.is_none_or(|id| p.id == id));
        let noun = change_noun(
            ws.pr_provider
                .as_deref()
                .or_else(|| available.first().map(|p| p.id.as_str())),
        );
        let has_change_link = ws.pr_url.is_some() || ws.pr_number.is_some();
        let expected = change_number(ws.pr_number, ws.pr_url.as_deref());
        let live = live.filter(|change| match expected {
            Some(number) => change.number == number,
            None => ws.pr_url.as_deref() == Some(change.url.as_str()),
        });
        let reviewable_status = matches!(ws.status.as_str(), "ready_to_merge" | "ready_for_review");
        let made_no_changes =
            ws.latest_run.is_some() && ws.stats.commits == 0 && ws.stats.files_changed == 0;
        Self {
            status: &ws.status,
            archived: ws.archived,
            approval: open_approval(ws),
            has_failure: ws.attentions.iter().any(|a| a.kind == "failure"),
            has_run: ws.latest_run.is_some(),
            has_change_link,
            change: most_restrictive(live, ws.change_request.as_ref()),
            change_error,
            noun,
            has_review_provider,
            can_open_change: !has_change_link
                && reviewable_status
                && has_review_provider
                && !made_no_changes,
            made_no_changes,
        }
    }
}

fn is_question(approval: &Attention) -> bool {
    matches!(approval.approval_action.as_str(), AGENT_QUESTION_ACTION | DISCOVERY_CHOICE_ACTION)
}

pub fn open_approval(ws: &Workstream) -> Option<&Attention> {
    ws.attentions.iter().find(|attention| attention.kind == "approval")
}

pub fn primary_action(cx: &ActionContext) -> Option<PrimaryAction> {
    use ActionKind::*;
    let no_run = || "There is no failed run to retry.".to_owned();
    if cx.archived {
        return None;
    }
    if let Some(approval) = cx.approval {
        return if is_question(approval) { action(Answer, "Answer") } else { action(Approve, "Approve") };
    }
    if cx.status == "needs_action" && cx.has_failure {
        return if cx.has_run {
            action(Retry, "Retry")
        } else {
            unavailable(Retry, "Retry", no_run())
        };
    }
    if matches!(cx.status, "running" | "queued") {
        return if cx.has_run {
            action(Cancel, "Cancel")
        } else {
            None
        };
    }
    if cx.status == "backlog" {
        return None;
    }
    if cx.status == "failed" {
        return if cx.has_run {
            action(Retry, "Retry")
        } else {
            unavailable(Retry, "Retry", no_run())
        };
    }
    if !matches!(cx.status, "ready_to_merge" | "ready_for_review") {
        return None;
    }
    let noun = cx.noun;
    if !cx.has_change_link && cx.made_no_changes {
        return None;
    }
    if !cx.has_change_link {
        if cx.can_open_change {
            return action(OpenChange, format!("Open {noun}"));
        }
        if !cx.has_review_provider && cx.status == "ready_to_merge" {
            return action(Merge, "Merge to main");
        }
        if cx.has_review_provider {
            return unavailable(
                OpenChange,
                format!("Open {noun}"),
                if cx.status == "ready_to_merge" {
                    "No review provider is available.".to_owned()
                } else {
                    "Available once a run completes.".to_owned()
                },
            );
        }
        return None;
    }
    let waiting = |provider: &str| {
        cx.change_error.map(str::to_owned).unwrap_or_else(|| {
            format!("Waiting for {provider} to report whether this {noun} can merge.")
        })
    };
    let Some(change) = cx.change else {
        return unavailable(Merge, format!("Checking {noun}…"), waiting("the provider"));
    };
    match readiness(Some(change)) {
        Readiness::Merged => Some(PrimaryAction {
            kind: SyncMerged,
            label: format!("Sync merged {noun}"),
            disabled: false,
            title: Some(format!(
                "The {noun} is already merged; advance the local base to finish."
            )),
        }),
        Readiness::Draft => Some(PrimaryAction {
            kind: MarkReady,
            label: "Set ready".to_owned(),
            disabled: false,
            title: Some(format!(
                "This {noun} is a draft. Mark it ready for review before merging."
            )),
        }),
        Readiness::Conflict => Some(PrimaryAction {
            kind: FixConflicts,
            label: "Fix conflicts".to_owned(),
            disabled: false,
            title: Some(format!(
                "This {noun} conflicts with its base. Start a run to resolve the conflict."
            )),
        }),
        Readiness::Ready => action(Merge, format!("Merge {noun}")),
        Readiness::Blocked => unavailable(
            Merge,
            format!("Merge {noun}"),
            blocker(change, noun).unwrap_or_else(|| format!("This {noun} is not mergeable yet.")),
        ),
        Readiness::Unknown => unavailable(
            Merge,
            format!("Checking {noun}…"),
            waiting(&change.provider),
        ),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub kind: &'static str,
    pub payload: Value,
    pub fallback_error: String,
}

impl Command {
    pub(crate) fn new(kind: &'static str, payload: Value, fallback_error: impl Into<String>) -> Self {
        Self {
            kind,
            payload,
            fallback_error: fallback_error.into(),
        }
    }

    pub fn resolve_approval(approval_id: &str, approved: bool) -> Self {
        Self::new(
            "approval.resolve",
            json!({ "approvalId": approval_id, "decision": if approved { "approved" } else { "denied" } }),
            "Could not resolve the approval.",
        )
    }

    pub fn resolve_investigation(
        approval_id: &str,
        approved: bool,
        remember: bool,
        reach: autopilot_contracts::investigate::InvestigationReach,
        note: Option<&str>,
    ) -> Self {
        let mut payload = json!({
            "approvalId": approval_id,
            "decision": if approved { "approved" } else { "denied" },
            "reach": reach.as_str(),
        });
        if remember {
            payload["remember"] = json!(true);
        }
        if let Some(note) = note.map(str::trim).filter(|note| !note.is_empty()) {
            payload["note"] = json!(note);
        }
        Self::new("approval.resolve", payload, "Could not resolve the approval.")
    }

    /// The option of a question, an answer in words, or an option with a remark.
    pub fn answer(approval_id: &str, option: Option<u32>, words: &str) -> Self {
        let mut payload = json!({ "approvalId": approval_id, "decision": "approved" });
        if let Some(number) = option {
            payload["option"] = json!(number);
        }
        if option.is_none() || !words.trim().is_empty() {
            payload["note"] = json!(words.trim());
        }
        Self::new("approval.resolve", payload, "Could not send the answer.")
    }

    pub fn approve_change(workstream_id: &str, head: &str) -> Self {
        Self::new(
            "workstream.review",
            json!({ "workstreamId": workstream_id, "decision": "approve", "head": head }),
            "Could not approve the change.",
        )
    }

    pub fn request_changes(workstream_id: &str, comments: &str) -> Self {
        Self::new(
            "workstream.review",
            json!({ "workstreamId": workstream_id, "decision": "request_changes", "comments": comments.trim() }),
            "Could not send the changes.",
        )
    }

    pub fn integrate(workstream_id: &str) -> Self {
        Self::new("workstream.integrate", json!({ "workstreamId": workstream_id }), "Integration failed.")
    }

    pub fn always_allow(approval_id: &str) -> Self {
        Self::new(
            "approval.resolve",
            json!({ "approvalId": approval_id, "decision": "approved", "remember": true }),
            "Could not resolve the approval.",
        )
    }

    pub fn auto_approve(approval_id: &str) -> Self {
        Self::new(
            "approval.resolve",
            json!({ "approvalId": approval_id, "decision": "approved", "autoApprove": true }),
            "Could not resolve the approval.",
        )
    }

    /// `to` is another agent of the workstream's group; `None` is its own.
    pub fn message(
        workstream_id: &str,
        to: Option<&str>,
        text: &str,
        interrupt: bool,
        attachments: &[crate::attachments::Attachment],
    ) -> Self {
        let mut payload = json!({
            "workstreamId": workstream_id,
            "text": text,
            "attachments": crate::attachments::payload(attachments),
        });
        if interrupt {
            payload["interrupt"] = Value::Bool(true);
        }
        if let Some(to) = to {
            payload["to"] = json!(to);
        }
        Self::new("workstream.message", payload, "Could not send")
    }

    pub fn report(workstream_id: &str, text: &str, request_key: &str) -> Self {
        Self::new(
            "workstream.report",
            json!({ "workstreamId": workstream_id, "text": text, "requestKey": request_key }),
            "Could not update the PM.",
        )
    }

    pub fn retry(run_id: &str) -> Self {
        Self::new(
            "task.retry",
            json!({ "runId": run_id }),
            "Could not retry the run.",
        )
    }

    pub fn stop(chat: &crate::chat::ChatRef) -> Self {
        Self::new(
            "chat.stop",
            json!({ "ref": chat }),
            "Could not stop the run.",
        )
    }

    pub fn select_harness(
        chat: &crate::chat::ChatRef,
        harness: &crate::harness::RequestFields,
    ) -> Self {
        Self::new(
            "chat.harness.select",
            json!({
                "ref": chat,
                "adapter": harness.adapter,
                "profileId": harness.profile_id,
                "model": harness.model,
            }),
            "Could not keep the harness choice.",
        )
    }

    pub fn run(self, client: &crate::api::ApiClient) -> Result<Option<Value>, String> {
        crate::api::run_command(client, self.kind, self.payload, &self.fallback_error)
    }

    pub fn cancel(run_id: &str) -> Self {
        Self::new(
            "run.cancel",
            json!({ "runId": run_id }),
            "Could not cancel the run.",
        )
    }

    pub fn discard_unpushed(workstream_id: &str) -> Self {
        Self::new(
            "workstream.unpushed.discard",
            json!({ "workstreamId": workstream_id }),
            "Could not discard the unpushed commits.",
        )
    }

    pub fn proceed_anyway(task_id: &str) -> Self {
        Self::new(
            "projectTask.decideDiscovery",
            crate::planning::discovery::accept_payload(task_id),
            crate::planning::discovery::DECIDE_FAILED,
        )
    }

    pub fn retry_unpushed(workstream_id: &str) -> Self {
        Self::new(
            "workstream.unpushed.retry",
            json!({ "workstreamId": workstream_id }),
            "Could not retry the push.",
        )
    }

    pub fn archive(workstream_id: &str, archived: bool) -> Self {
        Self::new(
            if archived {
                "workstream.archive"
            } else {
                "workstream.unarchive"
            },
            json!({ "workstreamId": workstream_id }),
            "Could not update the archive.",
        )
    }

    pub fn for_action(kind: ActionKind, ws: &Workstream, noun: &str) -> Option<Self> {
        let id = json!({ "workstreamId": ws.id });
        let run = ws.latest_run.as_ref().map(|run| run.id.as_str());
        Some(match kind {
            ActionKind::Approve => {
                Self::resolve_approval(open_approval(ws)?.approval_id.as_deref()?, true)
            }
            ActionKind::Cancel => Self::cancel(run?),
            ActionKind::Retry => Self::retry(run?),
            ActionKind::Merge | ActionKind::SyncMerged => Self::integrate(&ws.id),
            ActionKind::MarkReady => Self::new(
                "workstream.markReady",
                id,
                format!("Could not mark the {noun} ready."),
            ),
            ActionKind::FixConflicts => Self::new(
                "workstream.fixConflicts",
                id,
                "Could not start a conflict-resolution run.",
            ),
            ActionKind::OpenChange => Self::new(
                "workstream.openChange",
                id,
                format!("Could not open the {noun}."),
            ),
            ActionKind::Answer | ActionKind::ViewCi => return None,
        })
    }
}

pub fn success_note(
    kind: &str,
    result: Option<&Value>,
    ws: &Workstream,
    noun: &str,
    merged_by_provider: bool,
) -> Option<String> {
    let flag = |key: &str| {
        result
            .and_then(|r| r.get(key))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let base = &ws.base_branch;
    match kind {
        "workstream.message" => {
            if flag("interrupted") {
                Some("Interrupting this turn — your message becomes the next one, and any work already done is kept.".to_owned())
            } else if flag("queued") {
                Some("Queued — the agent picks this up when the current turn ends.".to_owned())
            } else if flag("requiresApproval") {
                Some("Sent — this follow-up needs your approval before it starts.".to_owned())
            } else {
                None
            }
        }
        "workstream.markReady" => Some(
            result
                .and_then(|r| r.get("message"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Marked the {noun} ready for review.")),
        ),
        "workstream.fixConflicts" => Some(if flag("queued") {
            format!("Queued a run to resolve the conflict with {base}.")
        } else {
            format!("Started a run to resolve the conflict with {base}.")
        }),
        "workstream.openChange" => Some(format!("Opened the {noun}.")),
        "workstream.integrate" => Some(if merged_by_provider {
            format!("Synced local {base} from the merged {noun}.")
        } else {
            format!("Merged into {base}.")
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ws(value: Value) -> Workstream {
        serde_json::from_value(value).expect("workstream")
    }

    fn change(state: &str) -> ChangeRequest {
        ChangeRequest {
            provider: "github".into(),
            number: 7,
            url: "https://github.com/o/r/pull/7".into(),
            mergeable_state: state.into(),
            ..Default::default()
        }
    }

    fn github() -> Vec<Provider> {
        serde_json::from_value(json!([{ "id": "github", "available": true, "capabilities": { "changeRequests": true } }]))
            .expect("providers")
    }

    fn primary(
        ws: &Workstream,
        providers: &[Provider],
        live: Option<&ChangeRequest>,
    ) -> Option<PrimaryAction> {
        primary_action(&ActionContext::new(ws, None, providers, live, None))
    }

    #[test]
    fn readiness_matches_the_contract() {
        assert_eq!(readiness(None), Readiness::Unknown);
        assert_eq!(readiness(Some(&change("dirty"))), Readiness::Conflict);
        assert_eq!(readiness(Some(&change("clean"))), Readiness::Ready);
        assert_eq!(readiness(Some(&change("draft"))), Readiness::Draft);
        assert_eq!(readiness(Some(&change(""))), Readiness::Unknown);
        assert_eq!(readiness(Some(&change("weird"))), Readiness::Blocked);
        let mut blocked = change("clean");
        blocked.mergeable = Some(false);
        assert_eq!(readiness(Some(&blocked)), Readiness::Blocked);
        let mut merged = change("dirty");
        merged.merged = true;
        assert_eq!(readiness(Some(&merged)), Readiness::Merged);
        assert_eq!(
            most_restrictive(Some(&change("clean")), Some(&change("dirty")))
                .map(|c| c.mergeable_state.as_str()),
            Some("dirty")
        );
    }

    #[test]
    fn a_question_is_answered_and_not_approved() {
        for asked in ["agent_question", "discovery_choice"] {
            let waiting = ws(json!({ "id": "w", "status": "needs_action", "attentions": [{ "id": "a", "kind": "approval", "approvalId": "ap", "approvalAction": asked }] }));
            let action = primary(&waiting, &[], None).unwrap();
            assert_eq!((action.kind, action.label.as_str()), (ActionKind::Answer, "Answer"), "{asked}");
            assert_eq!(Command::for_action(action.kind, &waiting, "pull request"), None, "the server refuses an approval without an answer");
        }
    }

    #[test]
    fn approval_wins_then_failure_then_run_state() {
        let approval = ws(json!({ "id": "w", "status": "needs_action",
            "latestRun": { "id": "r", "status": "pending_approval" },
            "attentions": [{ "id": "a", "kind": "approval", "approvalId": "ap" }, { "id": "f", "kind": "failure" }] }));
        assert_eq!(
            primary(&approval, &[], None).unwrap().kind,
            ActionKind::Approve
        );
        let cmd = Command::for_action(ActionKind::Approve, &approval, "pull request").unwrap();
        assert_eq!(cmd.kind, "approval.resolve");
        assert_eq!(
            cmd.payload,
            json!({ "approvalId": "ap", "decision": "approved" })
        );
        assert_eq!(
            Command::always_allow("ap").payload,
            json!({ "approvalId": "ap", "decision": "approved", "remember": true })
        );
        assert_eq!(
            Command::auto_approve("ap").payload,
            json!({ "approvalId": "ap", "decision": "approved", "autoApprove": true })
        );

        let failed = ws(
            json!({ "id": "w", "status": "needs_action", "latestRun": { "id": "r", "status": "failed" },
            "attentions": [{ "id": "f", "kind": "failure" }] }),
        );
        assert_eq!(primary(&failed, &[], None).unwrap().kind, ActionKind::Retry);
        assert_eq!(
            Command::for_action(ActionKind::Retry, &failed, "")
                .unwrap()
                .payload,
            json!({ "runId": "r" })
        );

        let running = ws(
            json!({ "id": "w", "status": "running", "latestRun": { "id": "r", "status": "running" } }),
        );
        assert_eq!(
            primary(&running, &[], None).unwrap().kind,
            ActionKind::Cancel
        );
        let imported = ws(json!({ "id": "w", "status": "running" }));
        assert_eq!(primary(&imported, &[], None), None);

        let archived = ws(
            json!({ "id": "w", "status": "failed", "archived": true, "latestRun": { "id": "r" } }),
        );
        assert_eq!(primary(&archived, &[], None), None);
    }

    #[test]
    fn a_local_repo_merges_to_main() {
        let local = ws(
            json!({ "id": "w", "status": "ready_to_merge", "repoUrl": null, "repoProvider": "local" }),
        );
        let action = primary(&local, &github(), None).unwrap();
        assert_eq!(
            (action.kind, action.label.as_str()),
            (ActionKind::Merge, "Merge to main")
        );
        assert_eq!(
            Command::for_action(ActionKind::Merge, &local, "")
                .unwrap()
                .kind,
            "workstream.integrate"
        );
    }

    #[test]
    fn a_run_that_changed_nothing_offers_no_change_request() {
        let empty = ws(json!({ "id": "w", "status": "ready_to_merge",
            "repoUrl": "https://github.com/o/r", "repoProvider": "github",
            "latestRun": { "id": "r", "status": "completed" },
            "stats": { "filesChanged": 0, "additions": 0, "deletions": 0, "commits": 0 } }));
        assert!(primary(&empty, &github(), None).is_none());

        let changed = ws(json!({ "id": "w", "status": "ready_to_merge",
            "repoUrl": "https://github.com/o/r", "repoProvider": "github",
            "latestRun": { "id": "r", "status": "completed" },
            "stats": { "filesChanged": 2, "additions": 3, "deletions": 0, "commits": 1 } }));
        assert_eq!(
            primary(&changed, &github(), None).unwrap().kind,
            ActionKind::OpenChange
        );
    }

    #[test]
    fn a_reviewable_repo_opens_a_change_request_first() {
        let remote = ws(json!({ "id": "w", "status": "ready_to_merge",
            "repoUrl": "https://github.com/o/r", "repoProvider": "github" }));
        let action = primary(&remote, &github(), None).unwrap();
        assert_eq!(
            (action.kind, action.label.as_str()),
            (ActionKind::OpenChange, "Open pull request")
        );
        assert!(!action.disabled);
        let action = primary(&remote, &[], None).unwrap();
        assert_eq!(
            action.label, "Merge to main",
            "no provider: integrate locally"
        );
    }

    #[test]
    fn a_linked_change_request_follows_the_forge() {
        let linked = |cached: Value| {
            ws(
                json!({ "id": "w", "status": "ready_to_merge", "prNumber": 7, "prUrl": "https://github.com/o/r/pull/7",
                "repoUrl": "https://github.com/o/r", "repoProvider": "github", "changeRequest": cached }),
            )
        };
        let unread = linked(Value::Null);
        let action = primary(&unread, &github(), None).unwrap();
        assert!(action.disabled);
        assert_eq!(action.label, "Checking pull request…");

        let clean = change("clean");
        assert_eq!(
            primary(&unread, &github(), Some(&clean)).unwrap().label,
            "Merge pull request"
        );
        let other = ChangeRequest {
            number: 8,
            ..change("clean")
        };
        assert!(
            primary(&unread, &github(), Some(&other)).unwrap().disabled,
            "another PR's reading is ignored"
        );

        let conflicted = linked(
            serde_json::to_value(
                json!({ "provider": "github", "number": 7, "mergeableState": "dirty" }),
            )
            .unwrap(),
        );
        assert_eq!(
            primary(&conflicted, &github(), Some(&clean)).unwrap().kind,
            ActionKind::FixConflicts
        );
        let draft = linked(json!({ "provider": "github", "number": 7, "draft": true }));
        assert_eq!(
            primary(&draft, &github(), None).unwrap().kind,
            ActionKind::MarkReady
        );
        let merged = linked(json!({ "provider": "github", "number": 7, "merged": true }));
        assert_eq!(
            primary(&merged, &github(), None).unwrap().kind,
            ActionKind::SyncMerged
        );
    }

    #[test]
    fn message_payload_matches_the_web_composer() {
        assert_eq!(
            Command::message("ws_1", None, "hi", false, &[]).payload,
            json!({ "workstreamId": "ws_1", "text": "hi", "attachments": [] })
        );
        assert_eq!(
            Command::message("ws_1", Some("ws_2"), "hi", false, &[]).payload["to"],
            json!("ws_2")
        );
        assert_eq!(
            Command::message("ws_1", None, "hi", true, &[]).payload["interrupt"],
            json!(true)
        );
        let shot = crate::attachments::Attachment {
            name: "shot.png".into(),
            mime_type: "image/png".into(),
            bytes: b"foo".to_vec(),
        };
        assert_eq!(
            Command::message("ws_1", None, "", false, &[shot]).payload,
            json!({
                "workstreamId": "ws_1", "text": "",
                "attachments": [{ "name": "shot.png", "mimeType": "image/png", "data": "Zm9v" }],
            })
        );
        assert_eq!(Command::archive("ws_1", false).kind, "workstream.unarchive");
        assert_eq!(Command::discard_unpushed("ws_1").kind, "workstream.unpushed.discard");
        assert_eq!(Command::retry_unpushed("ws_1").kind, "workstream.unpushed.retry");
    }

    #[test]
    fn change_numbers_come_from_the_field_or_the_url() {
        assert_eq!(change_number(Some(3), None), Some(3));
        assert_eq!(
            change_number(None, Some("https://gitlab.com/g/p/-/merge_requests/12")),
            Some(12)
        );
        assert_eq!(
            change_number(None, Some("https://github.com/o/r/pull/9/files")),
            Some(9)
        );
        assert_eq!(change_number(None, None), None);
    }

    #[test]
    fn success_notes_match_the_web() {
        let w = ws(json!({ "id": "w", "baseBranch": "main" }));
        let queued = json!({ "queued": true });
        assert_eq!(
            success_note(
                "workstream.message",
                Some(&queued),
                &w,
                "pull request",
                false
            )
            .as_deref(),
            Some("Queued — the agent picks this up when the current turn ends.")
        );
        assert_eq!(
            success_note("workstream.integrate", None, &w, "pull request", false).as_deref(),
            Some("Merged into main.")
        );
        assert_eq!(success_note("task.retry", None, &w, "", false), None);
    }
}
