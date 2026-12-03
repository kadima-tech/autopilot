//! A workstream whose branch lives on the forge. Port of
//! `apps/api/src/domain/forge-workspace.ts`: the claim decisions a grant
//! makes, unpushed work, renewing a run's forge credential
//! (`forgeAccessForRun`) with `AUTOPILOT_PLUGIN_HOST=rust`, and the wording
//! this server answers with. The forge comparison (`comparisonDiff`),
//! `forgeReport` and the retry/discard wording stay there with their callers.

use autopilot_contracts::domain::PushRefusalKind;
use autopilot_contracts::git_access::{seal_forge_git_access, split_git_config_env};
use autopilot_contracts::harness_credentials::SealedBoxEnvelope;
use autopilot_contracts::workstream_attention::push_refusal_fix;
use serde_json::Value;
use sqlx::PgPool;

use crate::domain::agent_tools::{active_run_for_token, text_field};
use crate::plugin_host::PluginHost;

/// Where a worker asks, with its lease's run token, for its repository's forge credential as it is now.
pub const FORGE_ACCESS_PATH: &str = "/api/agent/tools/forge-access";

pub const MIRROR: &str = "mirror";
pub const FORGE: &str = "forge";

const LOCAL_LABEL: &str = "Local mirror";

/// `forgeAccessForRun`: the forge's git credential for the run's repository,
/// sealed to the leased runtime's key, or why there is none.
pub async fn forge_access_for_run(db: &PgPool, host: &PluginHost, token: &str) -> anyhow::Result<Result<SealedBoxEnvelope, String>> {
    let active = match active_run_for_token(db, token, "This run already finished; its token no longer renews a forge credential").await? {
        Ok(active) => active,
        Err(refusal) => return Ok(Err(refusal.error)),
    };
    let repo_id = text_field(&active.ws, "repo_id");
    let remote: Option<Option<String>> = if repo_id.is_empty() {
        None
    } else {
        sqlx::query_scalar("select remote_url from repos where id = $1").bind(&repo_id).fetch_optional(db).await?
    };
    let url = remote.flatten().map(|url| autopilot_contracts::js::trim(&url).to_string()).unwrap_or_default();
    if url.is_empty() {
        return Ok(Err("This run's workstream has no repository on a forge".into()));
    }
    let public_key: Option<Option<String>> =
        sqlx::query_scalar("select public_key from runtimes where id = $1").bind(&active.runtime_id).fetch_optional(db).await?;
    let public_key = public_key.flatten().filter(|key| !key.is_empty());
    let access = split_git_config_env(&host.forge_git_env(&url).await);
    let has_credential = !access.env.is_empty() || !access.config.is_empty();
    let sealed = match public_key {
        Some(key) if has_credential => seal_forge_git_access(&access, &key).ok(),
        _ => None,
    };
    Ok(sealed.ok_or_else(|| {
        let label = host.forge_for_remote(&url).map_or_else(|| LOCAL_LABEL.to_string(), |(_, label)| label);
        format!("The control plane has no {label} credential it can hand this computer. Reconnect {label}, then retry.")
    }))
}

/// `fixedWorkspaceMode`: a workstream's mode, or none while no runtime has claimed it.
pub fn fixed_workspace_mode(workspace_mode: Option<&str>, repo_ready: Option<bool>) -> Option<&'static str> {
    match workspace_mode {
        Some("forge") => Some(FORGE),
        Some("mirror") => Some(MIRROR),
        // Prepared with no mode recorded: the branch is in the mirror and nowhere else.
        _ => (repo_ready == Some(true)).then_some(MIRROR),
    }
}

/// `WorkspaceClaimInput`.
pub struct WorkspaceClaimInput {
    pub fixed: Option<&'static str>,
    /// `git` or `shared`.
    pub git_transport: bool,
    /// The runtime advertised `capabilities.forgeWorkspace`.
    pub forge_workspace: bool,
    /// The repository's remote belongs to a registered forge.
    pub forge_provider: bool,
    /// That forge has a git credential which can be sealed to this runtime.
    pub forge_credential: bool,
}

/// What `decideWorkspaceClaim` answers: `{ mode }` or `{ skip }`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceClaim {
    Mode(&'static str),
    Skip(&'static str),
}

/// `decideWorkspaceClaim`: the mode a runtime takes a workstream in, or the mode that keeps it from taking it.
pub fn decide_workspace_claim(input: &WorkspaceClaimInput) -> WorkspaceClaim {
    let pushes_to_forge = input.git_transport && input.forge_workspace;
    let eligible = pushes_to_forge && input.forge_provider && input.forge_credential;
    match input.fixed {
        None => WorkspaceClaim::Mode(if eligible { FORGE } else { MIRROR }),
        Some(FORGE) => {
            if pushes_to_forge {
                WorkspaceClaim::Mode(FORGE)
            } else {
                WorkspaceClaim::Skip(FORGE)
            }
        }
        Some(_) => {
            if eligible {
                WorkspaceClaim::Skip(MIRROR)
            } else {
                WorkspaceClaim::Mode(MIRROR)
            }
        }
    }
}

/// `UnpushedWork`: commits of a workstream that exist only in one runtime's checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpushedWork {
    pub runtime_id: String,
    pub sha: String,
    /// The refusal kind as stored (`unpushed_refused`).
    pub refused: Option<String>,
}

/// `unpushedWorkOf`: a workstream row's unpushed commits, or none when the remote has everything.
pub fn unpushed_work_of(runtime_id: Option<&str>, sha: Option<&str>, refused: Option<&str>) -> Option<UnpushedWork> {
    let runtime_id = runtime_id.filter(|value| !value.is_empty())?;
    let sha = sha.filter(|value| !value.is_empty())?;
    Some(UnpushedWork { runtime_id: runtime_id.to_string(), sha: sha.to_string(), refused: refused.filter(|kind| !kind.is_empty()).map(str::to_string) })
}

/// `unpushedRefusedWaitReason`.
pub fn unpushed_refused_wait_reason(computer: &str, kind: &str) -> String {
    let fix = push_refusal_fix(PushRefusalKind::from_wire(kind).unwrap_or(PushRefusalKind::Other));
    format!("Waiting for the push to be retried: the forge refused this workstream's commits on {computer}. {fix}")
}

/// `decideUnpushedClaim`: true for `take`, false for `wait`.
pub fn decide_unpushed_claim(holder: Option<&str>, runtime_id: &str) -> bool {
    holder.is_none_or(|holder| holder == runtime_id)
}

/// `unpushedWaitReason`.
pub fn unpushed_wait_reason(computer: &str, online: bool) -> String {
    if online {
        format!("Waiting for {computer}: it holds this workstream's unpushed commits")
    } else {
        format!(
            "Waiting for {computer}, which is offline: it holds this workstream's unpushed commits. Bring it back online, or discard those commits to continue on another computer from what the forge has."
        )
    }
}

/// What `unpushedAfterRun` reads of a finished run.
pub struct FinishedRunReport<'a> {
    pub runtime_id: Option<&'a str>,
    /// `completed`, `failed` or `cancelled`.
    pub status: &'a str,
    pub head_sha: Option<&'a str>,
    pub unpushed_head: Option<&'a str>,
    /// The worker's `pushRefused` (`{ kind, retryable }`), if any.
    pub push_refused: Option<&'a Value>,
}

/// `unpushedAfterRun`: who holds unpushed commits after a run ended.
pub fn unpushed_after_run(current: Option<UnpushedWork>, run: &FinishedRunReport<'_>) -> Option<UnpushedWork> {
    let unpushed_head = run.unpushed_head.filter(|head| !head.is_empty());
    let runtime_id = run.runtime_id.filter(|id| !id.is_empty());
    if let (Some(head), Some(runtime_id)) = (unpushed_head, runtime_id) {
        let refused = run
            .push_refused
            .filter(|refused| refused.is_object() && !refused.get("retryable").is_some_and(js_truthy))
            .and_then(|refused| refused.get("kind"))
            .filter(|kind| js_truthy(kind))
            .map(|kind| kind.as_str().map_or_else(|| kind.to_string(), str::to_string));
        return Some(UnpushedWork { runtime_id: runtime_id.to_string(), sha: head.to_string(), refused });
    }
    let current = current?;
    if run.runtime_id != Some(current.runtime_id.as_str()) {
        return Some(current);
    }
    if run.head_sha.is_some_and(|head| !head.is_empty()) || run.status == "completed" {
        None
    } else {
        Some(current)
    }
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// `workspaceWaitReason`: why a queued run stays queued when no connected runtime can take its workstream's mode.
pub fn workspace_wait_reason(mode: &str) -> &'static str {
    if mode == MIRROR {
        "This workstream's branch exists only on the control plane, from before work was pushed straight to the forge. The connected computers work from the forge and cannot continue it. Start the ticket again as a new workstream."
    } else {
        "This workstream's branch lives on the forge. It is waiting for a computer that keeps its own checkout; the connected ones share the control plane's disk."
    }
}

/// `forgeTerminalMessage`: why nothing runs in a forge workstream's checkout on the control plane.
pub fn forge_terminal_message(runtime_name: Option<&str>) -> String {
    let place = match runtime_name {
        Some(name) if !name.is_empty() => format!("on {name}, the computer that last ran it"),
        _ => "on the computer that runs it".to_string(),
    };
    format!("This workstream's checkout lives {place}, not on the control plane, so a terminal cannot open here.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_names_the_computer_that_last_ran_the_work() {
        assert_eq!(
            forge_terminal_message(Some("Studio")),
            "This workstream's checkout lives on Studio, the computer that last ran it, not on the control plane, so a terminal cannot open here."
        );
        assert!(forge_terminal_message(Some("")).contains("lives on the computer that runs it"));
        assert!(forge_terminal_message(None).contains("lives on the computer that runs it"));
    }

    #[test]
    fn the_first_claim_fixes_the_mode_and_later_claims_respect_it() {
        let claim = |fixed, git, forge_workspace, provider, credential| {
            decide_workspace_claim(&WorkspaceClaimInput { fixed, git_transport: git, forge_workspace, forge_provider: provider, forge_credential: credential })
        };
        assert_eq!(claim(None, true, true, true, true), WorkspaceClaim::Mode(FORGE));
        assert_eq!(claim(None, true, true, true, false), WorkspaceClaim::Mode(MIRROR));
        assert_eq!(claim(None, false, true, true, true), WorkspaceClaim::Mode(MIRROR));
        assert_eq!(claim(Some(FORGE), true, true, false, false), WorkspaceClaim::Mode(FORGE));
        assert_eq!(claim(Some(FORGE), false, false, true, true), WorkspaceClaim::Skip(FORGE));
        assert_eq!(claim(Some(MIRROR), true, true, true, true), WorkspaceClaim::Skip(MIRROR));
        assert_eq!(claim(Some(MIRROR), true, true, true, false), WorkspaceClaim::Mode(MIRROR));
        assert_eq!(fixed_workspace_mode(None, Some(true)), Some(MIRROR));
        assert_eq!(fixed_workspace_mode(Some("forge"), Some(false)), Some(FORGE));
        assert_eq!(fixed_workspace_mode(None, None), None);
    }

    #[test]
    fn unpushed_commits_are_held_and_let_go_as_typescript_decides() {
        assert!(decide_unpushed_claim(None, "rt_a"));
        assert!(decide_unpushed_claim(Some("rt_a"), "rt_a"));
        assert!(!decide_unpushed_claim(Some("rt_b"), "rt_a"));
        let refused = serde_json::json!({ "kind": "credential", "retryable": false });
        let held = unpushed_after_run(None, &FinishedRunReport { runtime_id: Some("rt_a"), status: "failed", head_sha: None, unpushed_head: Some("abc"), push_refused: Some(&refused) });
        assert_eq!(held, Some(UnpushedWork { runtime_id: "rt_a".into(), sha: "abc".into(), refused: Some("credential".into()) }));
        let other = unpushed_after_run(held.clone(), &FinishedRunReport { runtime_id: Some("rt_b"), status: "completed", head_sha: Some("d"), unpushed_head: None, push_refused: None });
        assert_eq!(other, held);
        let failed = unpushed_after_run(held.clone(), &FinishedRunReport { runtime_id: Some("rt_a"), status: "failed", head_sha: None, unpushed_head: None, push_refused: None });
        assert_eq!(failed, held);
        assert_eq!(unpushed_after_run(held, &FinishedRunReport { runtime_id: Some("rt_a"), status: "completed", head_sha: None, unpushed_head: None, push_refused: None }), None);
        assert!(unpushed_refused_wait_reason("Studio", "rule").ends_with("Change the rule, then try the push again."));
        assert!(unpushed_wait_reason("Studio", true).starts_with("Waiting for Studio: it holds"));
    }
}

