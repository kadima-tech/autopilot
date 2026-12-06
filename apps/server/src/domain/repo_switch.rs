//! `autopilot repo switch`: an engineering agent that finds its checkout is
//! the wrong repository of its project asks to move the work. Port of
//! `projectRepos`, `repoSwitchOffered`, `repoSwitchPrompt` (the run brief),
//! `checkRepoSwitch`, `repoSwitchAccepted`, `repoSwitchOf`, `repoSwitchMessage`
//! and `repoSwitchObjective` in `apps/plugin-host/src/domain/repo-switch.ts`; the
//! switch is applied when the run ends (`run_completion.rs`).

use autopilot_contracts::js;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgPool;

const REPO_SWITCH_REASON_MAX: usize = 1000;
pub const REPO_SWITCH_COMMAND: &str = "autopilot repo switch";

pub struct ProjectRepo {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
}

/// What a run recorded, stored on `runs.repo_switch`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoSwitchRequest {
    pub repo_id: String,
    pub repo_name: String,
    pub from_repo_id: Option<String>,
    pub from_repo_name: Option<String>,
    pub reason: String,
    pub requested_at: String,
}

/// The project's repositories, in the order the project lists them.
pub async fn project_repos(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<ProjectRepo>> {
    let rows: Vec<(String, String, Option<String>)> =
        sqlx::query_as("select id, name, remote_url from repos where project_id = $1 order by sort_order asc, created_at asc")
            .bind(project_id)
            .fetch_all(db)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, remote_url)| ProjectRepo { id, name, remote_url: remote_url.filter(|url| !url.is_empty()) })
        .collect())
}

/// Only a project with another repository to move to offers the switch.
pub fn repo_switch_offered(repos: &[ProjectRepo], current_repo_id: Option<&str>) -> bool {
    repos.len() > 1 && repos.iter().any(|repo| Some(repo.id.as_str()) != current_repo_id)
}

/// The brief section naming this run's repository, the project's others and
/// how to move; empty when there is nowhere to go.
pub fn repo_switch_prompt(repos: &[ProjectRepo], current_repo_id: Option<&str>) -> String {
    if !repo_switch_offered(repos, current_repo_id) {
        return String::new();
    }
    let lines: Vec<String> = repos
        .iter()
        .map(|repo| {
            let remote = repo.remote_url.as_deref().map(|url| format!(" ({url})")).unwrap_or_default();
            let current = if Some(repo.id.as_str()) == current_repo_id { " — this checkout" } else { "" };
            format!("- {}{remote}{current}", repo.name)
        })
        .collect();
    format!(
        "\n\n## Repositories

This project has several repositories. This run's checkout is the one marked below.

{}

If the ticket targets another of these repositories, do not work around it and do not record discovery as blocked for it. Move the ticket instead:

    {REPO_SWITCH_COMMAND} <repository name> --reason \"<why this checkout is the wrong one>\"

Then stop without changing anything: this run opens no pull request, its workstream is closed, and the ticket starts again in that repository. If the repository the ticket needs is not listed, record discovery as blocked and name it.",
        lines.join("\n")
    )
}

fn find_project_repo<'a>(repos: &'a [ProjectRepo], wanted: &str) -> Option<&'a ProjectRepo> {
    let key = js::trim(wanted);
    if key.is_empty() {
        return None;
    }
    repos.iter().find(|repo| repo.id == key).or_else(|| repos.iter().find(|repo| repo.name.to_lowercase() == key.to_lowercase()))
}

/// Whether a run may move to the repository it asked for, as the request to store.
pub fn check_repo_switch(input: &Map<String, Value>, repos: &[ProjectRepo], run: &Map<String, Value>, ws: &Map<String, Value>) -> Result<RepoSwitchRequest, String> {
    let wanted = input.get("repo").and_then(Value::as_str).unwrap_or("");
    if js::trim(wanted).is_empty() {
        return Err("Name the repository to move to.".into());
    }
    if js::truthy(run.get("repo_switch")) {
        return Err("This run already asked to switch repository. Stop now.".into());
    }
    if run.get("mode").and_then(Value::as_str) == Some("conflict_fix") {
        return Err("A conflict-fix run repairs this branch and cannot switch repository.".into());
    }
    if js::truthy(ws.get("pr_url")) {
        return Err("This workstream already has a pull request, so its repository is settled. Start a new ticket for the other repository.".into());
    }
    let Some(target) = find_project_repo(repos, wanted) else {
        let names = repos.iter().map(|repo| repo.name.as_str()).collect::<Vec<_>>().join(", ");
        return Err(format!(
            "\"{}\" is not a repository of this project (it has: {}). If the ticket needs a repository the project does not have, record discovery as blocked and name it.",
            js::trim(wanted),
            if names.is_empty() { "none" } else { &names }
        ));
    };
    let repo_id = ws.get("repo_id").and_then(Value::as_str);
    let current = repos.iter().find(|repo| Some(repo.id.as_str()) == repo_id);
    if Some(target.id.as_str()) == repo_id {
        return Err(format!("This run is already in {}.", target.name));
    }
    let reason = input.get("reason").and_then(Value::as_str).map(|reason| js::truncate(js::trim(reason), REPO_SWITCH_REASON_MAX)).unwrap_or_default();
    Ok(RepoSwitchRequest {
        repo_id: target.id.clone(),
        repo_name: target.name.clone(),
        from_repo_id: current.map(|repo| repo.id.clone()),
        from_repo_name: current.map(|repo| repo.name.clone()),
        reason,
        requested_at: js::now_iso(),
    })
}

/// What the agent is told once the request is recorded.
pub fn repo_switch_accepted(request: &RepoSwitchRequest) -> String {
    format!(
        "Recorded. When this run ends the ticket starts again in {}. Stop now: change nothing here, and do not open a pull request or record discovery.",
        request.repo_name
    )
}

/// `repoSwitchOf`: the request stored on a run, or none when it made none.
pub fn repo_switch_of(run: &Map<String, Value>) -> Option<RepoSwitchRequest> {
    let raw = crate::db::stored_json(run.get("repo_switch").unwrap_or(&Value::Null));
    let raw = raw.as_object().filter(|raw| js::truthy(raw.get("repoId")))?;
    let text = |key: &str| js::to_string(raw.get(key).filter(|value| !value.is_null()));
    let present = |key: &str| raw.get(key).filter(|value| js::truthy(Some(value))).and_then(|value| js::to_string(Some(value)));
    Some(RepoSwitchRequest {
        repo_id: text("repoId").unwrap_or_default(),
        repo_name: text("repoName").or_else(|| text("repoId")).unwrap_or_default(),
        from_repo_id: present("fromRepoId"),
        from_repo_name: present("fromRepoName"),
        reason: text("reason").unwrap_or_default(),
        requested_at: text("requestedAt").unwrap_or_default(),
    })
}

/// `repoSwitchMessage`: the old workstream's account of the move.
pub fn repo_switch_message(request: &RepoSwitchRequest, outcome: Result<Option<&str>, &str>) -> String {
    let from = request.from_repo_name.as_deref().map(|name| format!(" from {name}")).unwrap_or_default();
    let why = if request.reason.is_empty() { String::new() } else { format!(" Reason: {}", request.reason) };
    match outcome {
        Err(error) => format!("The agent asked to move this work{from} to {}, but it could not be started there: {error}{why}", request.repo_name),
        Ok(workstream_id) => {
            let place = workstream_id.map(|id| format!(" ({id})")).unwrap_or_default();
            format!(
                "Moved{from} to {}: the agent found this checkout was the wrong repository. The work continues in a new workstream{place}; this one is closed without a pull request.{why}",
                request.repo_name
            )
        }
    }
}

/// `repoSwitchObjective`: the restarted work's objective, telling the next run why it is there.
pub fn repo_switch_objective(objective: &str, request: &RepoSwitchRequest) -> String {
    let from = request.from_repo_name.as_deref().unwrap_or("another repository");
    let why = if request.reason.is_empty() { ".".to_string() } else { format!(" because: {}", request.reason) };
    js::trim(&format!("{objective}\n\nThis work moved here from {from}{why}")).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_switch_names_another_repository_and_is_refused_when_it_cannot_be_a_clean_move() {
        let repos = vec![ProjectRepo { id: "repo_hub".into(), name: "open-gta2".into(), remote_url: None }, ProjectRepo { id: "repo_launcher".into(), name: "lan-launcher".into(), remote_url: Some("git@forge.test:o/l.git".into()) }];
        let object = |value: Value| value.as_object().unwrap().clone();
        let (run, ws) = (object(json!({ "mode": "work", "repo_switch": null })), object(json!({ "repo_id": "repo_hub", "pr_url": null })));
        let request = check_repo_switch(&object(json!({ "repo": "LAN-Launcher", "reason": " the launcher " })), &repos, &run, &ws).unwrap();
        assert_eq!((request.repo_id.as_str(), request.from_repo_name.as_deref(), request.reason.as_str()), ("repo_launcher", Some("open-gta2"), "the launcher"));
        assert_eq!(check_repo_switch(&object(json!({ "repo": "repo_launcher" })), &repos, &run, &ws).unwrap().repo_name, "lan-launcher");
        let refused = |run: Value, ws: Value| check_repo_switch(&object(json!({ "repo": "lan-launcher" })), &repos, &object(run), &object(ws)).err().unwrap();
        assert!(refused(json!({ "mode": "conflict_fix" }), json!({ "repo_id": "repo_hub" })).contains("conflict-fix run"));
        assert!(refused(json!({}), json!({ "repo_id": "repo_hub", "pr_url": "https://forge.test/pr/1" })).contains("already has a pull request"));
        assert!(refused(json!({ "repo_switch": { "repoId": "repo_launcher" } }), json!({})).contains("already asked"));
        assert!(repo_switch_offered(&repos, Some("repo_hub")) && !repo_switch_offered(&repos[..1], Some("repo_launcher")));
        let prompt = repo_switch_prompt(&repos, Some("repo_hub"));
        assert!(prompt.starts_with("\n\n## Repositories\n\nThis project has several repositories."));
        assert!(prompt.contains("- open-gta2 — this checkout\n- lan-launcher (git@forge.test:o/l.git)\n"));
        assert!(prompt.contains("    autopilot repo switch <repository name> --reason \"<why this checkout is the wrong one>\"\n"));
        assert_eq!(repo_switch_prompt(&repos[..1], Some("repo_hub")), "");
    }
}
