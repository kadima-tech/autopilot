use anyhow::Result;
use autopilot_contracts::discovery::{DISCOVERY_RECORD_COMMAND, REPO_FIND_COMMAND, REPO_LINK_COMMAND};
use autopilot_contracts::js;
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::domain::agent_tools::{AgentRun, Refusal, ToolAnswer};
use crate::domain::conductor::normalize_remote_url;
use crate::domain::planning_actions::Planning;
use crate::domain::repo_switch::{project_repos, ProjectRepo};
use crate::domain::store::append_workstream;
use crate::plugin_host::PluginHost;

const QUERY_MAX: usize = 200;
const SHOWN_MAX: usize = 20;
const REASON_MAX: usize = 1000;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FoundRepo {
    pub forge: String,
    pub full_name: String,
    pub remote_url: Option<String>,
    pub private: bool,
    pub description: Option<String>,
    pub exact: bool,
    pub linked_as: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoSearch {
    pub query: String,
    pub tried: Vec<String>,
    pub repositories: Vec<FoundRepo>,
    pub truncated: bool,
}

pub struct ForgeListing {
    pub forge: String,
    pub label: String,
    pub query: String,
    pub outcome: Result<Value, String>,
}

fn short_name(full_name: &str) -> &str {
    full_name.rsplit('/').next().unwrap_or(full_name)
}

fn is_exact(full_name: &str, query: &str) -> bool {
    let (full, query) = (full_name.to_lowercase(), query.to_lowercase());
    full == query || (!query.contains('/') && short_name(&full) == query)
}

fn linked_as(repos: &[ProjectRepo], remote_url: Option<&str>) -> Option<String> {
    let remote = normalize_remote_url(remote_url)?;
    repos.iter().find(|repo| normalize_remote_url(repo.remote_url.as_deref()).as_ref() == Some(&remote)).map(|repo| repo.name.clone())
}

pub fn search_queries(query: &str) -> Vec<String> {
    let query = js::trim(query).trim_end_matches(".git").trim_end_matches('/');
    let path = query.split_once("://").map_or(query, |(_, rest)| rest.split_once('/').map_or(rest, |(_, path)| path));
    let path = path.rsplit_once(':').map_or(path, |(_, path)| path);
    let mut queries = vec![path.to_string()];
    if path.contains('/') {
        queries.push(short_name(path).to_string());
    }
    queries.retain(|query| !query.is_empty());
    queries.dedup();
    queries
}

pub fn assemble_search(query: &str, listings: &[ForgeListing], linked: &[ProjectRepo]) -> RepoSearch {
    let mut tried = Vec::new();
    let mut repositories: Vec<FoundRepo> = Vec::new();
    let mut truncated = false;
    for listing in listings {
        match &listing.outcome {
            Err(error) => tried.push(format!("{} search for \"{}\" failed: {error}", listing.label, listing.query)),
            Ok(found) => {
                let listed = found.get("repositories").and_then(Value::as_array).cloned().unwrap_or_default();
                truncated |= found.get("truncated") == Some(&Value::Bool(true));
                tried.push(format!("{} search for \"{}\": {} found", listing.label, listing.query, listed.len()));
                for repo in listed {
                    let text = |key: &str| repo.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
                    let Some(full_name) = text("fullName") else { continue };
                    if repositories.iter().any(|known| known.forge == listing.forge && known.full_name.eq_ignore_ascii_case(&full_name)) {
                        continue;
                    }
                    let remote_url = text("remoteUrl");
                    repositories.push(FoundRepo {
                        forge: listing.forge.clone(),
                        exact: is_exact(&full_name, query),
                        linked_as: linked_as(linked, remote_url.as_deref()),
                        private: js::truthy(repo.get("private")),
                        description: text("description"),
                        remote_url,
                        full_name,
                    });
                }
            }
        }
    }
    repositories.sort_by_key(|repo| !repo.exact);
    truncated |= repositories.len() > SHOWN_MAX;
    repositories.truncate(SHOWN_MAX);
    RepoSearch { query: query.to_string(), tried, repositories, truncated }
}

fn found_line(repo: &FoundRepo) -> String {
    let mut line = format!("- {} ({}, {})", repo.full_name, repo.forge, if repo.private { "private" } else { "public" });
    if repo.exact {
        line += " · exact match";
    }
    if let Some(name) = &repo.linked_as {
        line += &format!(" · already linked as {name}");
    }
    if let Some(description) = &repo.description {
        line += &format!(" — {}", js::truncate(description, 160));
    }
    if let Some(remote) = &repo.remote_url {
        line += &format!("\n  {remote}");
    }
    line
}

pub fn search_message(search: &RepoSearch) -> String {
    let mut lines = vec![format!("Searched: {}.", if search.tried.is_empty() { "no forge in this project lists repositories".to_string() } else { search.tried.join("; ") })];
    if search.repositories.is_empty() {
        lines.push(format!(
            "Nothing the project's forge accounts reach matches \"{}\". Try the owner, part of the name or a word from its description, and the forge's own CLI. If it is still not found, record in `tried` each search and what it returned, and name in missingAccess the access that would reach it (an account with access to its owner).",
            search.query
        ));
        return lines.join("\n");
    }
    lines.extend(search.repositories.iter().map(found_line));
    if search.truncated {
        lines.push("More matched than are shown: narrow the query to see the rest.".into());
    }
    lines.push(format!(
        "Read the one the work references read-only: clone it into a temporary folder outside this checkout, or read its files through the forge. Never commit or push to it. If the change has to land there or the ticket needs it in the project, ask with `{REPO_LINK_COMMAND} <owner/name> --reason \"<why>\"`; nothing is linked until the user approves it."
    ));
    lines.join("\n")
}

pub async fn search_repositories(host: &PluginHost, project_id: &str, linked: &[ProjectRepo], query: &str) -> RepoSearch {
    let mut listings = Vec::new();
    for forge in host.forges().into_iter().filter(|forge| forge.repositories) {
        for candidate in search_queries(query) {
            let outcome = host.forge_call(&forge.id, "repositories.list", json!([project_id, candidate])).await.map_err(|err| err.message);
            let found = outcome.as_ref().is_ok_and(|found| found.get("repositories").and_then(Value::as_array).is_some_and(|repos| !repos.is_empty()));
            listings.push(ForgeListing { forge: forge.id.clone(), label: forge.label.clone(), query: candidate, outcome });
            if found {
                break;
            }
        }
    }
    assemble_search(&search_queries(query).into_iter().next().unwrap_or_default(), &listings, linked)
}

fn body_text(body: &Map<String, Value>, key: &str, max: usize) -> String {
    js::truncate(js::trim(body.get(key).and_then(Value::as_str).unwrap_or_default()), max).to_string()
}

pub async fn find(db: &sqlx::PgPool, host: &PluginHost, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
    let query = body_text(body, "query", QUERY_MAX);
    if query.is_empty() {
        return Ok(Err(Refusal::new("Name the repository to find: its name, owner/name, or part of either.")));
    }
    let linked = project_repos(db, &run.project_id).await?;
    let search = search_repositories(host, &run.project_id, &linked, &query).await;
    let message = search_message(&search);
    let mut answer = serde_json::to_value(&search)?;
    answer["message"] = json!(message);
    Ok(Ok(answer))
}

pub fn check_link<'a>(run: &AgentRun, full_name: &str, found: Option<&'a FoundRepo>) -> Result<&'a FoundRepo, String> {
    if run.ws.get("project_task_id").and_then(Value::as_str).is_none_or(str::is_empty) {
        return Err(format!("This run is not on a ticket, so there is nothing to link {full_name} for. Read it read-only, and say in your summary that the work needs it linked."));
    }
    let Some(found) = found else {
        return Err(format!(
            "{full_name} is not among the repositories the project's forge accounts reach. Search with `{REPO_FIND_COMMAND} <name>` and ask for one of the results by its exact owner/name."
        ));
    };
    if let Some(name) = &found.linked_as {
        return Err(format!("{full_name} is already linked to this project as {name}. If the work belongs there, move the ticket with `autopilot repo switch {name}`."));
    }
    Ok(found)
}

pub fn link_accepted(full_name: &str) -> String {
    format!(
        "Asked the user to link {full_name} to this project. Nothing is linked until they approve it. Keep reading it read-only meanwhile. If discovery cannot go on without it, `{DISCOVERY_RECORD_COMMAND}` blocked with `tried` and missingAccess \"Link {full_name}\": this request counts as asked."
    )
}

pub async fn link(p: &Planning<'_>, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
    let wanted = body_text(body, "repo", QUERY_MAX);
    let Some(full_name) = search_queries(&wanted).into_iter().next().filter(|name| name.contains('/')) else {
        return Ok(Err(Refusal::new(format!("Name the exact repository as owner/name. Find it with `{REPO_FIND_COMMAND} <name>` first."))));
    };
    let forge = body_text(body, "forge", 80);
    let linked = project_repos(p.db(), &run.project_id).await?;
    let search = search_repositories(p.reach.host, &run.project_id, &linked, &full_name).await;
    let found = search.repositories.iter().find(|repo| repo.full_name.eq_ignore_ascii_case(&full_name) && (forge.is_empty() || repo.forge == forge));
    let found = match check_link(run, &full_name, found) {
        Ok(found) => found,
        Err(refusal) => return Ok(Err(Refusal::new(refusal))),
    };
    let task_id = run.ws.get("project_task_id").and_then(Value::as_str).unwrap_or_default();
    let why = body_text(body, "reason", REASON_MAX);
    let reason = format!(
        "The engineering run on this ticket needs {}{}. Approving links it to the project; nothing is linked until you do.",
        found.full_name,
        if why.is_empty() { String::new() } else { format!(": {why}") }
    );
    let asked = match crate::domain::discovery_requests::request_repository_link(p, &run.project_id, task_id, &found.forge, &found.full_name, &reason).await? {
        Ok(asked) => asked,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    let mut tx = p.db().begin().await?;
    append_workstream(&mut tx, &run.workstream_id, &[("run.progress", json!({ "runId": run.run_id, "message": format!("Asked to link {}. {}", found.full_name, why) }))], "worker").await?;
    tx.commit().await?;
    Ok(Ok(json!({ "asked": asked, "repository": found, "message": link_accepted(&found.full_name) })))
}

pub fn unlinked_repositories_prompt(can_link: bool) -> String {
    let link = if can_link {
        format!(
            "3. Link: if the change has to land in that repository, or the ticket needs it in the project, ask for that exact repository with `{REPO_LINK_COMMAND} <owner/name> --reason \"<why>\"`. The user approves it; nothing is linked until they do, and you never link or create one yourself."
        )
    } else {
        "3. Link: this run is not on a ticket, so it cannot ask to link one. Say in your summary which exact repository the work needs linked.".to_string()
    };
    format!(
        "\n\n## Repositories the project has not linked

When the work needs code from a repository this project has not linked (a service, an SDK or a library the ticket names), find it and read it. Do not stop at its name.

1. Find: `{REPO_FIND_COMMAND} <name>` lists the repositories the project's forge accounts reach that match, exact matches first, and says which are already linked. When the name does not match exactly, try the owner, part of the name or a word from its description; the forge's own CLI, signed in with the same account, can search further.
2. Read: clone what you found read-only into a temporary folder outside this checkout, or read its files through the forge. Never commit or push to it.
{link}

A repository is never missing or unreachable from its name alone. Block on one only after searching: say in `tried` each search and what it returned, and in missingAccess the exact repository to link or the access that would reach it, such as an account with access to its owner."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(forge: &str, query: &str, repos: Value) -> ForgeListing {
        ForgeListing { forge: forge.into(), label: "GitHub".into(), query: query.into(), outcome: Ok(json!({ "repositories": repos, "truncated": false })) }
    }

    fn repo(full_name: &str, description: &str) -> Value {
        json!({ "fullName": full_name, "private": true, "description": description, "remoteUrl": format!("https://github.com/{full_name}.git") })
    }

    #[test]
    fn a_name_is_searched_as_given_and_by_its_last_part() {
        assert_eq!(search_queries(" veed-sdk "), vec!["veed-sdk"]);
        assert_eq!(search_queries("veedstudio/veed-sdk"), vec!["veedstudio/veed-sdk", "veed-sdk"]);
        assert_eq!(search_queries("https://github.com/veedstudio/veed-sdk-go.git"), vec!["veedstudio/veed-sdk-go", "veed-sdk-go"]);
        assert_eq!(search_queries("git@github.com:veedstudio/veed-sdk-go.git"), vec!["veedstudio/veed-sdk-go", "veed-sdk-go"]);
        assert!(search_queries("  ").is_empty());
    }

    #[test]
    fn a_search_for_a_name_that_is_not_a_repository_still_lists_what_it_matches() {
        let linked = vec![ProjectRepo { id: "repo_web".into(), name: "web".into(), remote_url: Some("git@github.com:veedstudio/veed-sdk-typescript.git".into()) }];
        let listings = [listing(
            "github",
            "veed-sdk",
            json!([
                repo("veedstudio/veed-public-sdk-generation", "Go-based OpenAPI generators that build and publish VEED public API SDKs"),
                repo("veedstudio/veed-sdk-go", "Official Go SDK for the VEED API"),
                repo("veedstudio/veed-sdk-typescript", "Official TypeScript/Node SDK for the VEED API"),
            ]),
        )];
        let search = assemble_search("veed-sdk", &listings, &linked);
        assert_eq!(search.tried, vec!["GitHub search for \"veed-sdk\": 3 found"]);
        assert!(search.repositories.iter().all(|repo| !repo.exact), "no repository is named exactly veed-sdk");
        assert_eq!(search.repositories[2].linked_as.as_deref(), Some("web"));
        let message = search_message(&search);
        assert!(message.contains("- veedstudio/veed-public-sdk-generation (github, private) — Go-based OpenAPI generators"), "{message}");
        assert!(message.contains("already linked as web"), "{message}");
        assert!(message.contains("autopilot repo link <owner/name>"), "{message}");
    }

    #[test]
    fn exact_matches_come_first_and_duplicates_across_queries_are_listed_once() {
        let listings = [
            listing("github", "acme/billing", json!([])),
            listing("github", "billing", json!([repo("acme/billing-ui", ""), repo("acme/billing", "")])),
            listing("github", "billing", json!([repo("acme/billing", "")])),
        ];
        let search = assemble_search("acme/billing", &listings, &[]);
        assert_eq!(search.repositories.iter().map(|repo| repo.full_name.as_str()).collect::<Vec<_>>(), ["acme/billing", "acme/billing-ui"]);
        assert!(search.repositories[0].exact && !search.repositories[1].exact);
        assert_eq!(search.tried.len(), 3);
    }

    #[test]
    fn nothing_found_says_what_was_searched_and_what_access_would_reach_it() {
        let failed = ForgeListing { forge: "github".into(), label: "GitHub".into(), query: "ghost".into(), outcome: Err("Connect GitHub before choosing or creating a repository.".into()) };
        let search = assemble_search("ghost", &[failed, listing("gitlab", "ghost", json!([]))], &[]);
        let message = search_message(&search);
        assert!(message.starts_with("Searched: GitHub search for \"ghost\" failed: Connect GitHub before choosing or creating a repository.; GitHub search for \"ghost\": 0 found."), "{message}");
        assert!(message.contains("an account with access to its owner"), "{message}");
        assert!(message.contains("`tried`"), "{message}");
    }

    fn run(project_task_id: Value) -> AgentRun {
        AgentRun {
            lease: Map::new(),
            run: Map::new(),
            ws: json!({ "project_task_id": project_task_id }).as_object().unwrap().clone(),
            workstream_id: "ws".into(),
            run_id: "run".into(),
            task_id: None,
            project_id: "proj".into(),
            runtime_id: None,
        }
    }

    #[test]
    fn a_link_names_a_reachable_unlinked_repository_on_a_ticket() {
        let found = FoundRepo { forge: "github".into(), full_name: "acme/sdk".into(), remote_url: None, private: false, description: None, exact: true, linked_as: None };
        assert_eq!(check_link(&run(json!("task")), "acme/sdk", Some(&found)), Ok(&found));
        assert!(check_link(&run(Value::Null), "acme/sdk", Some(&found)).unwrap_err().contains("not on a ticket"));
        assert!(check_link(&run(json!("task")), "acme/sdk", None).unwrap_err().contains("not among the repositories"));
        let linked = FoundRepo { linked_as: Some("sdk".into()), ..found.clone() };
        assert!(check_link(&run(json!("task")), "acme/sdk", Some(&linked)).unwrap_err().contains("already linked to this project as sdk"));
        assert!(link_accepted("acme/sdk").contains("Nothing is linked until they approve it"));
    }

    #[test]
    fn the_prompt_finds_reads_and_asks_and_never_blocks_on_a_name() {
        let prompt = unlinked_repositories_prompt(true);
        assert!(prompt.starts_with("\n\n## Repositories the project has not linked\n"));
        for part in ["autopilot repo find <name>", "read-only", "autopilot repo link <owner/name>", "never missing or unreachable from its name alone", "`tried`"] {
            assert!(prompt.contains(part), "{part}");
        }
        assert!(!unlinked_repositories_prompt(false).contains("autopilot repo link"));
    }
}
