//! A workstream whose branch lives on the forge. Port of the wording in
//! `apps/api/src/domain/forge-workspace.ts` that this server answers with,
//! and of renewing a run's forge credential (`forgeAccessForRun`) with
//! `AUTOPILOT_PLUGIN_HOST=rust`; the rest of that module (the forge
//! comparison, unpushed work) stays there.

use autopilot_contracts::harness_credentials::SealedBoxEnvelope;
use autopilot_contracts::git_access::{seal_forge_git_access, split_git_config_env};
use sqlx::PgPool;

use crate::domain::agent_tools::{active_run_for_token, text_field};
use crate::plugin_host::PluginHost;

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
    let access = split_git_config_env(&host.forge_git_env(&url).await.unwrap_or_default());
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
}
