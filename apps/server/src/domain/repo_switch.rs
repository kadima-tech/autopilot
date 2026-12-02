//! `autopilot repo switch`: an engineering agent that finds its checkout is
//! the wrong repository of its project asks to move the work. Port of
//! `projectRepos`, `checkRepoSwitch` and `repoSwitchAccepted` in
//! `apps/api/src/domain/repo-switch.ts`; applying the switch when the run ends
//! stays there with the run's completion.

use autopilot_contracts::js;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::PgPool;

const REPO_SWITCH_REASON_MAX: usize = 1000;

pub struct ProjectRepo {
    pub id: String,
    pub name: String,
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
    let rows: Vec<(String, String)> = sqlx::query_as("select id, name from repos where project_id = $1 order by sort_order asc, created_at asc")
        .bind(project_id)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().map(|(id, name)| ProjectRepo { id, name }).collect())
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_switch_names_another_repository_and_is_refused_when_it_cannot_be_a_clean_move() {
        let repos = vec![ProjectRepo { id: "repo_hub".into(), name: "open-gta2".into() }, ProjectRepo { id: "repo_launcher".into(), name: "lan-launcher".into() }];
        let object = |value: Value| value.as_object().unwrap().clone();
        let (run, ws) = (object(json!({ "mode": "work", "repo_switch": null })), object(json!({ "repo_id": "repo_hub", "pr_url": null })));
        let request = check_repo_switch(&object(json!({ "repo": "LAN-Launcher", "reason": " the launcher " })), &repos, &run, &ws).unwrap();
        assert_eq!((request.repo_id.as_str(), request.from_repo_name.as_deref(), request.reason.as_str()), ("repo_launcher", Some("open-gta2"), "the launcher"));
        assert_eq!(check_repo_switch(&object(json!({ "repo": "repo_launcher" })), &repos, &run, &ws).unwrap().repo_name, "lan-launcher");
        let refused = |run: Value, ws: Value| check_repo_switch(&object(json!({ "repo": "lan-launcher" })), &repos, &object(run), &object(ws)).err().unwrap();
        assert!(refused(json!({ "mode": "conflict_fix" }), json!({ "repo_id": "repo_hub" })).contains("conflict-fix run"));
        assert!(refused(json!({}), json!({ "repo_id": "repo_hub", "pr_url": "https://forge.test/pr/1" })).contains("already has a pull request"));
        assert!(refused(json!({ "repo_switch": { "repoId": "repo_launcher" } }), json!({})).contains("already asked"));
    }
}
