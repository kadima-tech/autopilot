use std::collections::{HashMap, HashSet};

use autopilot_contracts::discovery::{
    discovery_option, user_constraints, DiscoveryOptionInput, DISCOVERY_ITEM_MAX, DISCOVERY_LIST_MAX, DISCOVERY_OPTIONS_MAX, DISCOVERY_OPTIONS_MIN,
    DISCOVERY_PACKAGES_MAX, DISCOVERY_PACKAGE_RISK_MAX, DISCOVERY_PACKAGE_TITLE_MAX, REPRODUCTION_COMMAND_MAX, REPRODUCTION_OUTPUT_MAX,
};
use autopilot_contracts::js;
use serde::Serialize;
use serde_json::{json, Map, Value};

pub const DISCOVERY_CAPABILITY: &str = "discovery";
pub const DISCOVERY_AGENT: &str = "autopilot.discovery/agent";

pub const DISCOVERY_INSTRUCTIONS: &str = r#"## Discovery

You are judging a work package before any engineer changes code. You do not implement, open a pull request, or choose the verdict. You record what you observed; the decision is computed from that record.

Read every repository in the project, not only the one the package names. A repository you could not read stays unread, with the reason.

Record what you inspected, which repositories the work touches, dependencies on other tickets or work in flight, missing access or credentials, missing designs or decisions, the default branch's CI, whether contracts are intact, and work that conflicts with this package. For a bug, record the reproduction (an investigate run, a tool call, or a test that fails before the change).

A split lists at least two packages. Each one names the repository it targets and the risk it removes. You do not create those packages.

When there are materially different ways to solve the package, list them as `options` so the user chooses; you do not choose. Materially different means one leaves manual steps for a person (database operations, console clicks, a runbook) where another does not, or they carry clearly different risk or scope. Each option is `{"title","changes","manualSteps":[every step a person still does by hand],"repositories":[every repository it touches],"size":"small|medium|large","risk","violates":[a constraint the ticket states that it breaks, quoted exactly]}`. List at least two, or none: a single clear approach is no option.

Find out what you need instead of stopping at it. Read GitHub for the project's repositories with `gh`, read-only: the default branch's CI (`gh run list --branch <branch>`, `gh run view`), pull requests (`gh pr list|view|checks`) and issues (`gh issue list|view`). A tool that is not installed never stops you by itself: `gh` is on PATH even on a computer without it (its first call installs the official release into $AUTOPILOT_TOOLCHAIN_HOME), and any other CLI you need you install there too, without sudo or machine-wide changes. If it then needs a credential, record that credential as the gap, not the tool; if the install fails, say in `couldNotInspect` what you tried and why it failed. Run the project's builds and tests, inspect processes and ports, and start the app when that settles a question; commands run without asking. The control plane's state for this project (the playbook, this ticket and its earlier discovery, other tickets, workstreams with their latest run, the computers) is in your objective under "Project state"; read it there. You never write: no commit, push, comment, label or other change. A refused command names the restricted operation and another route; take that route instead of retrying.

A fact only a running computer or system shows, such as whether a worker machine has Docker or allows loopback TCP, or a failure that has to be reproduced where it happens, is not missing access. List it under `investigations`; the platform runs a read-only investigation on a computer that can answer and runs discovery again with its findings. Do not also list it in `couldNotInspect`.

When the work needs a repository the project does not have, or a credential or access you lack, record it as a gap and attach what the user can grant, so it is requested before work starts: `{"kind":"repository","summary","unblock","request":{"kind":"repository","forge":"github","fullName":"owner/name"}}` for a repository, or `{"kind":"credential","summary","unblock","request":{"kind":"config","key":"STRIPE_API_KEY","name":"Stripe API key","purpose":"why","scope":"project","secret":true}}` for a value.

A repository the project does not have is never missing or unreadable from its name alone. Search for it with the project's account (`gh search repos <name>`, `gh repo list <owner>`, `gh repo view <owner>/<name>`), read what you find read-only (`gh api repos/<owner>/<name>/contents/<path>`, or a clone in a temporary folder outside your working directory), and name the exact `owner/name` you found in the gap's request. When the search finds nothing you can read, the gap has no request: list in its `tried` each search and what it returned, and say in `unblock` what access would reach it, such as an account with access to its owner.

## Format

Every repository of the project is already checked out at its default branch in your working directory, in a folder named after the repository. Read the code there; do not clone or fetch them, and do not use stale copies elsewhere on the machine. Only a repository the project does not have is read from the forge, as above.

Write `discovery.json` as one JSON object. The server rejects any other shape, and then asks you to fix it. Allowed values, exactly:
- `touches`: a list of `{"repoId","summary","dependsOnRepoIds":[repoId…]}`; `repoId` is the id given in the repository list.
- `dependencies`: a list of `{"id","title","kind":"ticket"|"work","blocks":true|false,"repoId"?}`. Leave it out when there are none.
- `gaps`: a list of `{"kind":"credential"|"access"|"repository"|"decision","summary","unblock"?,"request"?,"tried"?}`. No other kind exists; never invent one. `tried` lists what you tried before recording the gap.
- `signals`: a list of `{"repoId","read":"read"|"unreadable"|"not_tried","unreadReason"?,"ci":"green"|"red"|"pending"|"none"|"unknown","contracts":"ok"|"broken"|"none"|"unknown"}`.
- `investigations`: a list of `{"question","scope"?}`: one fact each, and where to look (a computer, an app, a log, a port).
- `inspected`, `couldNotInspect`, `risks` and `questions` are lists of text.

`couldNotInspect` is for what neither you nor an investigation can read. Name each item so a person knows what to supply (the system, the computer or the credential that has it), and add a gap with its `request` when one exists. If you could not read a repository or a part of one, say so honestly: set `"read":"unreadable"` with `unreadReason` in its `signals` entry and name it in `couldNotInspect`. That is a valid, complete answer; a guess is not. If a list has nothing to say, use `[]`."#;

const UNSEARCHED_REPOSITORY: &str = "A repository gap without a request must list in `tried` how you searched for the repository and what each search returned. A repository is never missing from its name alone: search for it, and when you find it, name its exact owner/name in the request.";

const CI: &[&str] = &["green", "red", "pending", "none", "unknown"];
const CONTRACTS: &[&str] = &["ok", "broken", "none", "unknown"];
const READ: &[&str] = &["read", "unreadable", "not_tried"];
const SUMMARY_MAX: usize = 4000;
const REPRODUCTION_HOWS: &[&str] = &["investigate", "tool", "test"];

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryRepo {
    pub id: String,
    pub name: String,
    pub read: String,
    pub unread_reason: Option<String>,
    pub ci: String,
    pub contracts: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryTouch {
    pub repo_id: String,
    pub summary: String,
    pub depends_on_repo_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryProposalPackage {
    pub title: String,
    pub summary: String,
    pub risk: String,
    pub repo_id: String,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiscoveryProposal {
    pub reason: String,
    pub packages: Vec<DiscoveryProposalPackage>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryGap {
    pub kind: String,
    pub summary: String,
    pub unblock: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tried: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryDependency {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub blocks: bool,
    pub repo_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryConflict {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub repo_id: Option<String>,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DiscoveryDesign {
    Status(String),
    InProgress { design_task_id: String, design_task_title: String, stage: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiscoveryReproduction {
    pub how: String,
    pub target: Option<String>,
    pub command: String,
    pub observed: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoveryPackageSnap {
    pub id: String,
    pub title: String,
    pub objective: String,
    pub bug: bool,
    pub kind: String,
    pub repo_id: Option<String>,
    pub requested_repo_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DiscoverySnapshot {
    pub package: DiscoveryPackageSnap,
    pub repositories: Vec<DiscoveryRepo>,
    pub inspected: Vec<String>,
    pub could_not_inspect: Vec<String>,
    pub summary: String,
    pub risks: Vec<String>,
    pub questions: Vec<String>,
    pub dependencies: Vec<DiscoveryDependency>,
    pub conflicts: Vec<DiscoveryConflict>,
    pub gaps: Vec<DiscoveryGap>,
    pub touches: Vec<DiscoveryTouch>,
    pub proposal: Option<DiscoveryProposal>,
    pub design: DiscoveryDesign,
    pub reproduction: Option<DiscoveryReproduction>,
    pub options: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiscoveryFinding {
    pub code: String,
    pub summary: String,
    pub unblock: Option<String>,
    pub effect: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryChild {
    pub title: String,
    pub summary: String,
    pub risk: String,
    pub repo_id: String,
    pub repo_name: String,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryBrief {
    pub summary: String,
    pub inspected: Vec<String>,
    pub risks: Vec<String>,
    pub repo_id: String,
    pub repo_name: String,
    pub reproduction: Option<DiscoveryReproduction>,
    pub related: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryOutcome {
    pub verdict: &'static str,
    pub headline: String,
    pub reasons: Vec<DiscoveryFinding>,
    pub brief: Option<DiscoveryBrief>,
    pub children: Option<Vec<DiscoveryChild>>,
    pub blockers: Vec<DiscoveryFinding>,
    pub questions: Vec<String>,
    pub withheld_split: Option<Vec<DiscoveryChild>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<Value>>,
}

enum Target {
    Split { children: Vec<DiscoveryChild>, repos: Vec<DiscoveryRepo> },
    One(DiscoveryRepo),
    Blocked(DiscoveryFinding),
    Human(DiscoveryFinding),
}

pub fn finding(code: &str, summary: impl Into<String>, effect: &'static str, unblock: Option<String>) -> DiscoveryFinding {
    DiscoveryFinding { code: code.into(), summary: summary.into(), unblock, effect, request: None }
}

type Parsed<T> = Result<T, String>;

fn record<'a>(value: &'a Value, label: &str) -> Parsed<&'a Map<String, Value>> {
    value.as_object().ok_or_else(|| format!("{label} must be an object."))
}

/// At most `max` UTF-16 units; empty only when allowed.
fn as_text(value: Option<&Value>, max: usize, allow_empty: bool) -> Option<String> {
    let trimmed = js::trim(value?.as_str()?);
    if (!allow_empty && trimmed.is_empty()) || js::length(trimmed) > max {
        return None;
    }
    Some(trimmed.to_string())
}

fn text_error(value: Option<&Value>, label: &str, max: usize, allow_empty: bool) -> Option<String> {
    let Some(text) = value.and_then(Value::as_str) else { return Some(format!("{label} must be text.")) };
    let trimmed = js::trim(text);
    if !allow_empty && trimmed.is_empty() {
        return Some(format!("{label} is required."));
    }
    (js::length(trimmed) > max).then(|| format!("{label} must be at most {max} characters."))
}

fn absent(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null)) || value == Some(&json!(""))
}

fn optional_text(value: Option<&Value>, max: usize, too_long: &str) -> Parsed<Option<String>> {
    if absent(value) {
        return Ok(None);
    }
    as_text(value, max, false).map(Some).ok_or_else(|| too_long.to_string())
}

fn list<'a>(value: Option<&'a Value>, label: &str, max: usize, too_many: impl FnOnce() -> String) -> Parsed<&'a [Value]> {
    let items = value.unwrap_or(&Value::Null);
    let Some(items) = items.as_array() else { return Err(format!("{label} must be a list.")) };
    if items.len() > max {
        return Err(too_many());
    }
    Ok(items)
}

fn or_empty(value: Option<&Value>) -> Option<&Value> {
    static EMPTY: std::sync::LazyLock<Value> = std::sync::LazyLock::new(|| json!([]));
    match value {
        None | Some(Value::Null) => Some(&EMPTY),
        some => some,
    }
}

fn string_list(value: Option<&Value>, label: &str) -> Parsed<Vec<String>> {
    let items = list(or_empty(value), label, DISCOVERY_LIST_MAX, || format!("{label} lists at most {DISCOVERY_LIST_MAX} items."))?;
    items
        .iter()
        .map(|entry| as_text(Some(entry), DISCOVERY_ITEM_MAX, false).ok_or_else(|| format!("Each {label} entry is required text of at most {DISCOVERY_ITEM_MAX} characters.")))
        .collect()
}

fn one_of(value: Option<&Value>, allowed: &[&str], label: &str) -> Parsed<String> {
    match value.and_then(Value::as_str) {
        Some(text) if allowed.contains(&text) => Ok(text.to_string()),
        _ => Err(format!("{label} must be one of {}.", allowed.join(", "))),
    }
}

fn parse_repo(value: &Value) -> Parsed<DiscoveryRepo> {
    let row = record(value, "A repository")?;
    let (Some(id), Some(name)) = (as_text(row.get("id"), 200, false), as_text(row.get("name"), 200, false)) else {
        return Err("A repository needs an id and a name.".into());
    };
    let read = one_of(row.get("read"), READ, "Repository read")?;
    let ci = one_of(row.get("ci"), CI, "Repository CI")?;
    let contracts = one_of(row.get("contracts"), CONTRACTS, "Repository contracts")?;
    let unread_reason = optional_text(row.get("unreadReason"), DISCOVERY_ITEM_MAX, "A repository's unread reason is too long.")?;
    Ok(DiscoveryRepo { id, name, read, unread_reason, ci, contracts })
}

fn parse_snapshot(input: &Value) -> Parsed<DiscoverySnapshot> {
    let row = record(input, "Discovery")?;
    let pkg = record(row.get("package").unwrap_or(&Value::Null), "package")?;
    let id = as_text(pkg.get("id"), 200, false);
    let title = as_text(pkg.get("title"), 300, false);
    let objective_value = pkg.get("objective").filter(|value| !value.is_null()).cloned().unwrap_or(json!(""));
    let objective_error = text_error(Some(&objective_value), "objective", SUMMARY_MAX, true);
    let (Some(id), Some(title)) = (id, title) else { return Err("The package needs an id and a title.".into()) };
    if let Some(error) = objective_error {
        return Err(error);
    }
    let kind = match pkg.get("kind").and_then(Value::as_str) {
        Some(kind @ ("engineering" | "design")) => kind.to_string(),
        _ => return Err("The package kind must be engineering or design.".into()),
    };
    let Some(bug) = pkg.get("bug").and_then(Value::as_bool) else { return Err("The package must say whether it is a bug.".into()) };
    let repo_id = optional_text(pkg.get("repoId"), 200, "The package repository id is too long.")?;
    let requested_repo_name = optional_text(pkg.get("requestedRepoName"), 200, "The requested repository name is too long.")?;

    let Some(listed) = row.get("repositories").and_then(Value::as_array) else { return Err("repositories must list every repository in the project.".into()) };
    if listed.len() > DISCOVERY_LIST_MAX {
        return Err(format!("A project lists at most {DISCOVERY_LIST_MAX} repositories here."));
    }
    let mut repositories = Vec::new();
    let mut seen = HashSet::new();
    for entry in listed {
        let repo = parse_repo(entry)?;
        if !seen.insert(repo.id.clone()) {
            return Err(format!("Repository {} is listed twice.", repo.id));
        }
        repositories.push(repo);
    }

    let inspected = string_list(row.get("inspected"), "inspected")?;
    let could_not_inspect = string_list(row.get("couldNotInspect"), "couldNotInspect")?;
    let risks = string_list(row.get("risks"), "risks")?;
    let questions = string_list(row.get("questions"), "questions")?;
    let summary_text = row.get("summary").and_then(Value::as_str).unwrap_or_default();
    if let Some(error) = text_error(Some(&json!(summary_text)), "summary", SUMMARY_MAX, true) {
        return Err(error);
    }

    let dependencies = parse_dependencies(or_empty(row.get("dependencies")))?;
    let conflicts = parse_conflicts(or_empty(row.get("conflicts")))?;
    let gaps = parse_gaps(or_empty(row.get("gaps")))?;
    let touches = parse_touches(or_empty(row.get("touches")))?;
    let proposal = parse_proposal(row.get("proposal"))?;
    let design = parse_design(row.get("design").unwrap_or(&Value::Null))?;
    let reproduction = parse_reproduction(row.get("reproduction"))?;
    let objective = as_text(Some(&objective_value), SUMMARY_MAX, true).unwrap_or_default();
    let options = parse_options(or_empty(row.get("options")), &user_constraints(&objective))?;

    Ok(DiscoverySnapshot {
        package: DiscoveryPackageSnap { id, title, objective, bug, kind, repo_id, requested_repo_name },
        repositories,
        inspected,
        could_not_inspect,
        summary: js::trim(summary_text).to_string(),
        risks,
        questions,
        dependencies,
        conflicts,
        gaps,
        touches,
        proposal,
        design,
        reproduction,
        options,
    })
}

fn parse_options(value: Option<&Value>, constraints: &[String]) -> Parsed<Vec<Value>> {
    let items = list(value, "options", DISCOVERY_OPTIONS_MAX as usize, || format!("options lists at most {DISCOVERY_OPTIONS_MAX} approaches."))?;
    let mut options = Vec::new();
    for (index, entry) in items.iter().enumerate() {
        let Ok(parsed) = autopilot_contracts::schema::parse::<DiscoveryOptionInput>(entry) else {
            return Err(format!("Option {} needs a title, what it changes and a size (small, medium or large).", index + 1));
        };
        options.push(serde_json::to_value(discovery_option(&parsed, constraints)).map_err(|err| err.to_string())?);
    }
    Ok(if options.len() >= DISCOVERY_OPTIONS_MIN { options } else { Vec::new() })
}

fn parse_dependencies(value: Option<&Value>) -> Parsed<Vec<DiscoveryDependency>> {
    let items = list(value, "dependencies", DISCOVERY_LIST_MAX, || format!("dependencies lists at most {DISCOVERY_LIST_MAX} items."))?;
    items
        .iter()
        .map(|entry| {
            let row = record(entry, "A dependency")?;
            let (Some(id), Some(title)) = (as_text(row.get("id"), 200, false), as_text(row.get("title"), 300, false)) else {
                return Err("A dependency needs an id and a title.".to_string());
            };
            let kind = match row.get("kind").and_then(Value::as_str) {
                Some(kind @ ("ticket" | "work")) => kind.to_string(),
                _ => return Err("A dependency kind must be ticket or work.".into()),
            };
            let Some(blocks) = row.get("blocks").and_then(Value::as_bool) else { return Err("A dependency must say whether it blocks.".into()) };
            let repo_id = optional_text(row.get("repoId"), 200, "A dependency repository id is too long.")?;
            Ok(DiscoveryDependency { id, title, kind, blocks, repo_id })
        })
        .collect()
}

fn parse_conflicts(value: Option<&Value>) -> Parsed<Vec<DiscoveryConflict>> {
    let items = list(value, "conflicts", DISCOVERY_LIST_MAX, || format!("conflicts lists at most {DISCOVERY_LIST_MAX} items."))?;
    items
        .iter()
        .map(|entry| {
            let row = record(entry, "A conflict")?;
            let (Some(id), Some(title), Some(summary)) =
                (as_text(row.get("id"), 200, false), as_text(row.get("title"), 300, false), as_text(row.get("summary"), DISCOVERY_ITEM_MAX, false))
            else {
                return Err("A conflict needs an id, a title and a summary.".to_string());
            };
            let kind = match row.get("kind").and_then(Value::as_str) {
                Some(kind @ ("same_ticket" | "overlapping_paths" | "same_repo")) => kind.to_string(),
                _ => return Err("A conflict kind must be same_ticket, overlapping_paths or same_repo.".into()),
            };
            let repo_id = if absent(row.get("repoId")) { None } else { as_text(row.get("repoId"), 200, false) };
            Ok(DiscoveryConflict { id, title, kind, repo_id, summary })
        })
        .collect()
}

fn parse_gaps(value: Option<&Value>) -> Parsed<Vec<DiscoveryGap>> {
    let items = list(value, "gaps", DISCOVERY_LIST_MAX, || format!("gaps lists at most {DISCOVERY_LIST_MAX} items."))?;
    items
        .iter()
        .map(|entry| {
            let row = record(entry, "A gap")?;
            let Some(summary) = as_text(row.get("summary"), DISCOVERY_ITEM_MAX, false) else { return Err("A gap needs a summary.".to_string()) };
            let kind = match row.get("kind").and_then(Value::as_str) {
                Some(kind @ ("credential" | "access" | "repository" | "decision")) => kind.to_string(),
                _ => return Err("A gap kind must be credential, access, repository or decision.".into()),
            };
            let unblock = optional_text(row.get("unblock"), DISCOVERY_ITEM_MAX, "A gap's unblock text is too long.")?;
            let request = parse_request(row.get("request"), &kind)?;
            let tried = string_list(row.get("tried"), "tried")?;
            if kind == "repository" && request.is_none() && tried.is_empty() {
                return Err(UNSEARCHED_REPOSITORY.into());
            }
            Ok(DiscoveryGap { kind, summary, unblock, request, tried })
        })
        .collect()
}

fn request_key(key: &str) -> bool {
    let mut chars = key.chars();
    chars.next().is_some_and(|first| first.is_ascii_alphabetic())
        && key.chars().count() <= 80
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn parse_request(value: Option<&Value>, gap_kind: &str) -> Parsed<Option<Value>> {
    let Some(value) = value.filter(|value| !value.is_null()) else { return Ok(None) };
    let row = record(value, "A gap's request")?;
    let kind = row.get("kind").and_then(Value::as_str);
    if kind == Some("repository") && gap_kind == "repository" {
        let (Some(forge), Some(full_name)) = (as_text(row.get("forge"), 80, false), as_text(row.get("fullName"), 200, false)) else {
            return Err("A repository request needs a forge and a fullName (owner/name).".into());
        };
        return Ok(Some(json!({ "kind": "repository", "forge": forge, "fullName": full_name })));
    }
    if kind == Some("config") && matches!(gap_kind, "credential" | "access") {
        let key = as_text(row.get("key"), 80, false).filter(|key| request_key(key));
        let (Some(key), Some(name)) = (key, as_text(row.get("name"), 120, false)) else {
            return Err("A config request needs a key (letters, digits, _ . -) and a name.".into());
        };
        let purpose = as_text(Some(row.get("purpose").filter(|v| !v.is_null()).unwrap_or(&json!(""))), 2000, true).unwrap_or_default();
        return Ok(Some(json!({
            "kind": "config",
            "key": key,
            "name": name,
            "purpose": purpose,
            "scope": if row.get("scope").and_then(Value::as_str) == Some("account") { "account" } else { "project" },
            "secret": row.get("secret") != Some(&Value::Bool(false)),
        })));
    }
    Err("A gap's request must be a repository request on a repository gap, or a config request on a credential or access gap.".into())
}

fn text_ids(value: Option<&Value>, max: usize, error: &str) -> Parsed<Vec<String>> {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|id| as_text(Some(id), max, false).ok_or_else(|| error.to_string()))
        .collect()
}

fn parse_touches(value: Option<&Value>) -> Parsed<Vec<DiscoveryTouch>> {
    let items = list(value, "touches", DISCOVERY_PACKAGES_MAX, || format!("touches lists at most {DISCOVERY_PACKAGES_MAX} repositories."))?;
    items
        .iter()
        .map(|entry| {
            let row = record(entry, "A touch")?;
            let (Some(repo_id), Some(summary)) = (as_text(row.get("repoId"), 200, false), as_text(row.get("summary"), DISCOVERY_ITEM_MAX, false)) else {
                return Err("A touch needs a repository id and a summary.".to_string());
            };
            if row.get("dependsOnRepoIds").and_then(Value::as_array).is_some_and(|ids| ids.len() > DISCOVERY_PACKAGES_MAX) {
                return Err("A touch depends on too many repositories.".into());
            }
            let depends_on_repo_ids = text_ids(row.get("dependsOnRepoIds"), 200, "A touch dependency must be a repository id.")?;
            Ok(DiscoveryTouch { repo_id, summary, depends_on_repo_ids })
        })
        .collect()
}

fn parse_proposal(value: Option<&Value>) -> Parsed<Option<DiscoveryProposal>> {
    let Some(value) = value.filter(|value| !value.is_null()) else { return Ok(None) };
    let row = record(value, "proposal")?;
    let Some(reason) = as_text(row.get("reason"), DISCOVERY_ITEM_MAX, false) else { return Err("A split proposal needs a reason.".into()) };
    let Some(listed) = row.get("packages").and_then(Value::as_array) else { return Err("A split proposal needs packages.".into()) };
    if listed.len() < 2 {
        return Err("A split needs at least two work packages.".into());
    }
    if listed.len() > DISCOVERY_PACKAGES_MAX {
        return Err(format!("A split names at most {DISCOVERY_PACKAGES_MAX} packages."));
    }
    let packages = listed
        .iter()
        .map(|entry| {
            let pkg = record(entry, "A package")?;
            let fields = (
                as_text(pkg.get("title"), DISCOVERY_PACKAGE_TITLE_MAX, false),
                as_text(pkg.get("summary"), DISCOVERY_ITEM_MAX, false),
                as_text(pkg.get("risk"), DISCOVERY_PACKAGE_RISK_MAX, false),
                as_text(pkg.get("repoId"), 200, false),
            );
            let (Some(title), Some(summary), Some(risk), Some(repo_id)) = fields else {
                return Err("Each proposed package needs a title, a summary, the risk it removes, and a repository.".to_string());
            };
            let depends_on = text_ids(pkg.get("dependsOn"), DISCOVERY_PACKAGE_TITLE_MAX, "A package dependency must be the title of another package.")?;
            Ok(DiscoveryProposalPackage { title, summary, risk, repo_id, depends_on })
        })
        .collect::<Parsed<Vec<_>>>()?;
    Ok(Some(DiscoveryProposal { reason, packages }))
}

fn parse_design(value: &Value) -> Parsed<DiscoveryDesign> {
    let row = record(value, "design")?;
    match row.get("status").and_then(Value::as_str) {
        Some(status @ ("not_required" | "unknown" | "approved" | "skipped" | "missing")) => Ok(DiscoveryDesign::Status(status.to_string())),
        Some("in_progress") => {
            let (Some(design_task_id), Some(design_task_title)) = (as_text(row.get("designTaskId"), 200, false), as_text(row.get("designTaskTitle"), 300, false)) else {
                return Err("An in-progress design needs its ticket id and title.".into());
            };
            let stage = optional_text(row.get("stage"), 80, "The design stage name is too long.")?;
            Ok(DiscoveryDesign::InProgress { design_task_id, design_task_title, stage })
        }
        _ => Err("design status is not one this discovery understands.".into()),
    }
}

fn parse_reproduction(value: Option<&Value>) -> Parsed<Option<DiscoveryReproduction>> {
    let Some(value) = value.filter(|value| !value.is_null()) else { return Ok(None) };
    let row = record(value, "reproduction")?;
    let Some(how) = row.get("how").and_then(Value::as_str).filter(|how| REPRODUCTION_HOWS.contains(how)) else {
        return Err("reproduction.how must be investigate, tool or test.".into());
    };
    let (Some(command), Some(observed)) = (as_text(row.get("command"), REPRODUCTION_COMMAND_MAX, false), as_text(row.get("observed"), REPRODUCTION_OUTPUT_MAX, false)) else {
        return Err("A reproduction needs the command and the output that shows the failure.".into());
    };
    let target = optional_text(row.get("target"), DISCOVERY_ITEM_MAX, "The reproduction target is too long.")?;
    Ok(Some(DiscoveryReproduction { how: how.to_string(), target, command, observed }))
}

enum Named {
    None,
    Missing,
    Repo(DiscoveryRepo),
}

fn named_repo(snapshot: &DiscoverySnapshot, repos: &HashMap<&str, &DiscoveryRepo>) -> Named {
    if let Some(id) = &snapshot.package.repo_id {
        return repos.get(id.as_str()).map_or(Named::Missing, |repo| Named::Repo((*repo).clone()));
    }
    let Some(wanted) = snapshot.package.requested_repo_name.as_ref().map(|name| name.to_lowercase()).filter(|name| !name.is_empty()) else { return Named::None };
    snapshot.repositories.iter().find(|repo| repo.name.to_lowercase() == wanted).map_or(Named::Missing, |repo| Named::Repo(repo.clone()))
}

fn child_from_repo(snapshot: &DiscoverySnapshot, repo: &DiscoveryRepo, summary: &str) -> DiscoveryChild {
    DiscoveryChild {
        title: js::truncate(&format!("{} · {}", snapshot.package.title, repo.name), DISCOVERY_PACKAGE_TITLE_MAX),
        summary: summary.to_string(),
        risk: format!("Changes stay in {}.", repo.name),
        repo_id: repo.id.clone(),
        repo_name: repo.name.clone(),
        depends_on: Vec::new(),
    }
}

fn cycle_among(children: &[DiscoveryChild]) -> Option<String> {
    let titles: HashMap<&str, &DiscoveryChild> = children.iter().map(|child| (child.title.as_str(), child)).collect();
    fn walk<'a>(title: &'a str, titles: &HashMap<&'a str, &'a DiscoveryChild>, visiting: &mut HashSet<&'a str>, visited: &mut HashSet<&'a str>) -> bool {
        if visited.contains(title) {
            return false;
        }
        if !visiting.insert(title) {
            return true;
        }
        for next in titles.get(title).map(|child| child.depends_on.as_slice()).unwrap_or_default() {
            if titles.contains_key(next.as_str()) && walk(next, titles, visiting, visited) {
                return true;
            }
        }
        visiting.remove(title);
        visited.insert(title);
        false
    }
    let (mut visiting, mut visited) = (HashSet::new(), HashSet::new());
    children.iter().find(|child| walk(&child.title, &titles, &mut visiting, &mut visited)).map(|child| child.title.clone())
}

fn split_cycle(loop_title: String) -> Target {
    Target::Human(finding("split_cycle", format!("The split's dependencies cycle through \"{loop_title}\"."), "needs_human", None))
}

fn plan_target(snapshot: &DiscoverySnapshot) -> Target {
    let repos: HashMap<&str, &DiscoveryRepo> = snapshot.repositories.iter().map(|repo| (repo.id.as_str(), repo)).collect();
    let named = named_repo(snapshot, &repos);
    if matches!(named, Named::Missing) {
        let label = [&snapshot.package.requested_repo_name, &snapshot.package.repo_id]
            .into_iter()
            .flatten()
            .find(|label| !label.is_empty())
            .cloned()
            .unwrap_or_else(|| "the named repository".into());
        return Target::Blocked(finding(
            "repo_missing",
            format!("{label} is not a repository of this project."),
            "blocked",
            Some(format!("Add {label} to the project, or retarget the package.")),
        ));
    }
    let named = match named {
        Named::Repo(repo) => Some(repo),
        _ => None,
    };

    if let Some(proposal) = &snapshot.proposal {
        if let Some(missing) = proposal.packages.iter().find(|pkg| !repos.contains_key(pkg.repo_id.as_str())) {
            return Target::Blocked(finding(
                "repo_missing",
                format!("The proposed package \"{}\" targets {}, which is not a repository of this project.", missing.title, missing.repo_id),
                "blocked",
                Some(format!("Add that repository to the project, or retarget \"{}\".", missing.title)),
            ));
        }
        let mut covered: Vec<&str> = Vec::new();
        for pkg in &proposal.packages {
            if !covered.contains(&pkg.repo_id.as_str()) {
                covered.push(&pkg.repo_id);
            }
        }
        let uncovered: Vec<&DiscoveryTouch> = snapshot.touches.iter().filter(|touch| !covered.contains(&touch.repo_id.as_str())).collect();
        if !uncovered.is_empty() {
            let names = uncovered.iter().map(|touch| repos.get(touch.repo_id.as_str()).map_or(touch.repo_id.as_str(), |repo| repo.name.as_str())).collect::<Vec<_>>().join(", ");
            return Target::Human(finding(
                "split_incomplete",
                format!("The proposed split does not cover {names}."),
                "needs_human",
                Some("Include every repository the work touches, or drop it from the work.".into()),
            ));
        }
        let children: Vec<DiscoveryChild> = proposal
            .packages
            .iter()
            .map(|pkg| {
                let repo = repos[pkg.repo_id.as_str()];
                DiscoveryChild {
                    title: pkg.title.clone(),
                    summary: pkg.summary.clone(),
                    risk: pkg.risk.clone(),
                    repo_id: repo.id.clone(),
                    repo_name: repo.name.clone(),
                    depends_on: pkg.depends_on.clone(),
                }
            })
            .collect();
        let unknown: Vec<&str> = children
            .iter()
            .flat_map(|child| child.depends_on.iter().filter(|title| !children.iter().any(|other| &other.title == *title)).map(String::as_str))
            .collect();
        if !unknown.is_empty() {
            return Target::Human(finding("split_dependency", format!("The split depends on {}, which is not one of the packages.", unknown.join(", ")), "needs_human", None));
        }
        if let Some(loop_title) = cycle_among(&children) {
            return split_cycle(loop_title);
        }
        return Target::Split { children, repos: covered.iter().map(|id| repos[id].clone()).collect() };
    }

    if let Some(unknown) = snapshot.touches.iter().find(|touch| !repos.contains_key(touch.repo_id.as_str())) {
        return Target::Blocked(finding(
            "repo_missing",
            format!("The work touches {}, which is not a repository of this project.", unknown.repo_id),
            "blocked",
            Some("Add that repository to the project, or drop it from the work.".into()),
        ));
    }
    let mut touch_repos: Vec<DiscoveryRepo> = Vec::new();
    for touch in &snapshot.touches {
        if !touch_repos.iter().any(|repo| repo.id == touch.repo_id) {
            touch_repos.push(repos[touch.repo_id.as_str()].clone());
        }
    }
    if touch_repos.len() > DISCOVERY_PACKAGES_MAX {
        return Target::Human(finding(
            "split_too_wide",
            format!("This work touches {} repositories. A split can name at most {DISCOVERY_PACKAGES_MAX} packages.", touch_repos.len()),
            "needs_human",
            Some("Group the repositories into fewer packages.".into()),
        ));
    }
    let touch_of = |repo_id: &str| snapshot.touches.iter().find(|touch| touch.repo_id == repo_id).expect("a touched repository has its touch");
    if touch_repos.len() >= 2 {
        if let Some(named) = named.as_ref().filter(|named| !touch_repos.iter().any(|repo| repo.id == named.id)) {
            let names = touch_repos.iter().map(|repo| repo.name.as_str()).collect::<Vec<_>>().join(", ");
            return Target::Human(finding("repo_conflict", format!("The package names {}, but the work touches {names}.", named.name), "needs_human", None));
        }
        let mut children: Vec<DiscoveryChild> = touch_repos.iter().map(|repo| child_from_repo(snapshot, repo, &touch_of(&repo.id).summary)).collect();
        let title_by_repo: HashMap<String, String> = children.iter().map(|child| (child.repo_id.clone(), child.title.clone())).collect();
        for child in &mut children {
            child.depends_on = touch_of(&child.repo_id).depends_on_repo_ids.iter().filter_map(|id| title_by_repo.get(id).cloned()).filter(|title| !title.is_empty()).collect();
        }
        if let Some(loop_title) = cycle_among(&children) {
            return split_cycle(loop_title);
        }
        return Target::Split { children, repos: touch_repos };
    }
    if let (1, Some(named)) = (touch_repos.len(), named.as_ref()) {
        if touch_repos[0].id != named.id {
            return Target::Human(finding(
                "repo_conflict",
                format!("The package names {}, but the work inspected is in {}.", named.name, touch_repos[0].name),
                "needs_human",
                None,
            ));
        }
    }
    if let Some(named) = named {
        return Target::One(named);
    }
    if touch_repos.len() == 1 {
        return Target::One(touch_repos.remove(0));
    }
    match snapshot.repositories.as_slice() {
        [only] => Target::One(only.clone()),
        [] => Target::Blocked(finding("repo_absent", "The project has no repository to read.", "blocked", Some("Add a repository to the project.".into()))),
        all => {
            let names = all.iter().map(|repo| repo.name.as_str()).collect::<Vec<_>>().join(", ");
            Target::Human(finding("repo_ambiguous", format!("Which repository should this target? The project has {names}."), "needs_human", None))
        }
    }
}

fn scope_of<'a>(snapshot: &'a DiscoverySnapshot, target: &'a Target) -> Vec<&'a DiscoveryRepo> {
    match target {
        Target::One(repo) => vec![repo],
        Target::Split { repos, .. } => repos.iter().collect(),
        Target::Human(finding) if finding.code == "repo_ambiguous" => snapshot.repositories.iter().collect(),
        _ => Vec::new(),
    }
}

fn critical_findings(snapshot: &DiscoverySnapshot, scope: &[&DiscoveryRepo]) -> Vec<DiscoveryFinding> {
    let scoped: HashSet<&str> = scope.iter().map(|repo| repo.id.as_str()).collect();
    let mut found = Vec::new();
    for repo in &snapshot.repositories {
        let in_scope = scoped.contains(repo.id.as_str());
        let name = &repo.name;
        match repo.ci.as_str() {
            "red" => found.push(finding("ci_red", format!("CI on the default branch of {name} is red."), "note", None)),
            "unknown" => found.push(finding("ci_unknown", format!("CI on the default branch of {name} could not be read."), "note", None)),
            "pending" if in_scope => found.push(finding("ci_pending", format!("CI on the default branch of {name} has not finished."), "note", None)),
            _ => {}
        }
        match repo.contracts.as_str() {
            "broken" if in_scope => found.push(finding(
                "contracts_broken",
                format!("Contracts in {name} are broken."),
                "blocked",
                Some(format!("Repair the contracts in {name}, then run discovery again.")),
            )),
            "broken" => found.push(finding("contracts_broken_elsewhere", format!("Contracts in {name} are broken. This package does not target it."), "note", None)),
            "unknown" if in_scope => {
                found.push(finding("contracts_unknown", format!("Contract status for {name} was not read."), "blocked", Some(format!("Read whether {name}'s contracts are intact."))))
            }
            _ => {}
        }
    }
    found
}

fn outcome(verdict: &'static str, headline: String, reasons: Vec<DiscoveryFinding>) -> DiscoveryOutcome {
    DiscoveryOutcome { verdict, headline, reasons, brief: None, children: None, blockers: Vec::new(), questions: Vec::new(), withheld_split: None, options: None }
}

fn gap_summary(gap: &DiscoveryGap) -> String {
    if gap.tried.is_empty() {
        return gap.summary.clone();
    }
    format!("{} Tried: {}.", gap.summary, gap.tried.join("; "))
}

fn decide(snapshot: &DiscoverySnapshot) -> DiscoveryOutcome {
    if snapshot.package.kind == "design" {
        let reason = finding("design_ticket", "Discovery judges engineering packages. This one is a design ticket.", "needs_human", None);
        let summary = reason.summary.clone();
        return DiscoveryOutcome { questions: vec![summary.clone()], ..outcome("needs_human", summary, vec![reason]) };
    }

    let target = plan_target(snapshot);
    let mut reasons: Vec<DiscoveryFinding> = Vec::new();
    if snapshot.repositories.is_empty() {
        reasons.push(finding("repo_absent", "The project has no repository to read.", "blocked", Some("Add a repository to the project.".into())));
    }
    for repo in snapshot.repositories.iter().filter(|repo| repo.read != "read") {
        let why = repo.unread_reason.as_ref().map(|reason| format!(" {reason}")).unwrap_or_default();
        reasons.push(if repo.read == "not_tried" {
            finding("repo_not_read", format!("{} was not read.", repo.name), "blocked", Some(format!("Read {} and run discovery again.", repo.name)))
        } else {
            finding("repo_unreadable", format!("{} could not be read.{why}", repo.name), "blocked", Some(format!("Grant read access to {} and run discovery again.", repo.name)))
        });
    }
    if snapshot.inspected.is_empty() {
        reasons.push(finding("uninspected", "Discovery has not recorded what it inspected.", "blocked", Some("Inspect the repositories and record what was read.".into())));
    }
    let asks_for_access = snapshot.gaps.iter().any(|gap| gap.kind != "decision" && gap.unblock.is_some());
    for item in &snapshot.could_not_inspect {
        let unblock = (!asks_for_access).then(|| format!("Tell discovery where {item} can be read (the computer, system or account that has it), then run discovery again."));
        reasons.push(finding("could_not_inspect", format!("Could not inspect {item}."), "blocked", unblock));
    }
    if let Target::Blocked(found) | Target::Human(found) = &target {
        if !reasons.iter().any(|item| item.code == found.code && item.summary == found.summary) {
            reasons.push(found.clone());
        }
    }
    reasons.extend(critical_findings(snapshot, &scope_of(snapshot, &target)));

    for dependency in snapshot.dependencies.iter().filter(|dependency| dependency.blocks) {
        reasons.push(finding(
            "dependency",
            format!("{} is still in the way.", dependency.title),
            "blocked",
            Some(format!("Finish {}, or drop the dependency, before this package starts.", dependency.title)),
        ));
    }
    match &snapshot.design {
        DiscoveryDesign::Status(status) if status == "missing" => reasons.push(finding(
            "design_missing",
            "This package needs a design and none is linked.",
            "blocked",
            Some("Approve and pin a design, or record that the package does not need one.".into()),
        )),
        DiscoveryDesign::InProgress { design_task_title, stage, .. } => {
            let place = stage.as_ref().map(|stage| format!(" (stage {stage})")).unwrap_or_default();
            reasons.push(finding(
                "design_missing",
                format!("This package is blocked by design \"{design_task_title}\"{place}."),
                "blocked",
                Some(format!("Approve \"{design_task_title}\" and pin its spec, or skip the design with a reason.")),
            ));
        }
        DiscoveryDesign::Status(status) if status == "unknown" => reasons.push(finding("design_undecided", "Decide whether this package needs a design before engineering.", "needs_human", None)),
        DiscoveryDesign::Status(_) => {}
    }
    for gap in &snapshot.gaps {
        match &gap.unblock {
            Some(unblock) if gap.kind != "decision" => reasons.push(DiscoveryFinding {
                request: gap.request.clone(),
                ..finding(if gap.kind == "credential" { "credential" } else { "access_missing" }, gap_summary(gap), "blocked", Some(unblock.clone()))
            }),
            _ => reasons.push(finding("decision", gap.summary.clone(), "needs_human", None)),
        }
    }
    for conflict in &snapshot.conflicts {
        if conflict.kind == "same_repo" {
            reasons.push(finding("same_repo", conflict.summary.clone(), "note", None));
        } else {
            reasons.push(finding(
                "conflict",
                conflict.summary.clone(),
                "blocked",
                Some(format!("Wait until {} finishes, or stop it, before starting this package.", conflict.title)),
            ));
        }
    }
    if snapshot.package.bug && snapshot.reproduction.is_none() {
        reasons.push(finding(
            "bug_unreproduced",
            "This package reports a failure and it has not been reproduced.",
            "blocked",
            Some("Observe the failure with an investigate run, a tool call, or a test that fails before the change, and record that output.".into()),
        ));
    }
    for question in &snapshot.questions {
        reasons.push(finding("question", question.clone(), "needs_human", None));
    }

    let blockers: Vec<DiscoveryFinding> = reasons.iter().filter(|item| item.effect == "blocked").cloned().collect();
    let questions: Vec<String> = reasons.iter().filter(|item| item.effect == "needs_human").map(|item| item.summary.clone()).collect();
    let (children, split_repos) = match &target {
        Target::Split { children, repos } => (Some(children.clone()), Some(repos)),
        _ => (None, None),
    };
    let related: Vec<String> = snapshot
        .dependencies
        .iter()
        .filter(|item| !item.blocks)
        .map(|item| item.title.clone())
        .chain(snapshot.conflicts.iter().filter(|item| item.kind == "same_repo").map(|item| item.title.clone()))
        .collect();

    if let Some(first) = blockers.first() {
        let headline = first.summary.clone();
        return DiscoveryOutcome { blockers, questions, withheld_split: children, ..outcome("blocked", headline, reasons) };
    }
    let human = match &target {
        Target::Human(found) => Some(found.summary.clone()),
        _ => None,
    };
    if !questions.is_empty() || human.is_some() {
        let human_summary = human.unwrap_or_else(|| "A person needs to decide.".into());
        let headline = questions.first().cloned().unwrap_or_else(|| human_summary.clone());
        let questions = if questions.is_empty() { vec![human_summary] } else { questions };
        return DiscoveryOutcome { questions, withheld_split: children, ..outcome("needs_human", headline, reasons) };
    }
    if let Some(repos) = split_repos {
        let reason = snapshot.proposal.as_ref().map(|proposal| proposal.reason.clone()).unwrap_or_else(|| {
            format!("The work touches {} and should be one package per repository.", repos.iter().map(|repo| repo.name.as_str()).collect::<Vec<_>>().join(", "))
        });
        reasons.push(finding("split", reason.clone(), "note", None));
        return DiscoveryOutcome { children, ..outcome("split", reason, reasons) };
    }
    if snapshot.summary.is_empty() {
        let missing = finding("brief_missing", "A package handed to engineering needs a brief.", "blocked", Some("Record what was found, in a few sentences.".into()));
        let headline = missing.summary.clone();
        reasons.push(missing.clone());
        return DiscoveryOutcome { blockers: vec![missing], ..outcome("blocked", headline, reasons) };
    }
    if !snapshot.options.is_empty() {
        reasons.push(finding("options", snapshot.summary.clone(), "note", None));
        return DiscoveryOutcome { options: Some(snapshot.options.clone()), ..outcome("options", snapshot.summary.clone(), reasons) };
    }
    let repo = match &target {
        Target::One(repo) => repo.clone(),
        _ => snapshot.repositories[0].clone(),
    };
    let note_risks: Vec<String> = reasons.iter().filter(|item| item.effect == "note").map(|item| item.summary.clone()).collect();
    let mut risks = snapshot.risks.clone();
    risks.extend(note_risks.into_iter().filter(|risk| !snapshot.risks.contains(risk)));
    reasons.push(finding("ready", snapshot.summary.clone(), "note", None));
    DiscoveryOutcome {
        brief: Some(DiscoveryBrief {
            summary: snapshot.summary.clone(),
            inspected: snapshot.inspected.clone(),
            risks,
            repo_id: repo.id,
            repo_name: repo.name,
            reproduction: snapshot.reproduction.clone(),
            related,
        }),
        ..outcome("ready", snapshot.summary.clone(), reasons)
    }
}

pub fn assess_discovery(input: &Value) -> Result<DiscoveryOutcome, String> {
    parse_snapshot(input).map(|snapshot| decide(&snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(over: Value) -> Value {
        let mut repo = json!({ "id": "repo_api", "name": "api", "read": "read", "unreadReason": null, "ci": "green", "contracts": "ok" });
        merge(&mut repo, over);
        repo
    }

    fn web(over: Value) -> Value {
        let mut base = json!({ "id": "repo_web", "name": "web" });
        merge(&mut base, over);
        repo(base)
    }

    fn merge(target: &mut Value, over: Value) {
        for (key, value) in over.as_object().cloned().unwrap_or_default() {
            target[key] = value;
        }
    }

    fn package(over: Value) -> Value {
        let mut package = json!({
            "id": "ptask_1", "title": "Queue webhooks", "objective": "Deliver through the queue.", "bug": false,
            "kind": "engineering", "repoId": "repo_api", "requestedRepoName": null,
        });
        merge(&mut package, over);
        package
    }

    fn snap(over: Value) -> Value {
        let mut snapshot = json!({
            "package": package(json!({})),
            "repositories": [repo(json!({}))],
            "inspected": ["apps/plugin-host/src/domain/discovery.ts"],
            "couldNotInspect": [],
            "summary": "The queue is local to the api repository.",
            "risks": ["The queue has no retry yet."],
            "questions": [],
            "dependencies": [],
            "conflicts": [],
            "gaps": [],
            "touches": [],
            "proposal": null,
            "design": { "status": "not_required" },
            "reproduction": null,
            "options": [],
        });
        merge(&mut snapshot, over);
        snapshot
    }

    fn outcome(input: Value) -> DiscoveryOutcome {
        assess_discovery(&input).expect("a well-formed snapshot")
    }

    fn touch(repo_id: &str, depends: &[&str]) -> Value {
        json!({ "repoId": repo_id, "summary": format!("{repo_id}."), "dependsOnRepoIds": depends })
    }

    #[test]
    fn a_verified_package_in_one_repository_is_ready_for_that_repository() {
        let judged = outcome(snap(json!({})));
        assert_eq!(judged.verdict, "ready");
        let brief = judged.brief.unwrap();
        assert_eq!((brief.repo_id.as_str(), brief.repo_name.as_str()), ("repo_api", "api"));
        assert_eq!(brief.risks, ["The queue has no retry yet."]);
        assert!(judged.children.is_none());
    }

    #[test]
    fn a_missing_repository_or_credential_blocks_with_what_to_request() {
        let request = json!({ "kind": "repository", "forge": "github", "fullName": "kadima-tech/autopilot-web" });
        let judged = outcome(snap(json!({ "gaps": [{ "kind": "repository", "summary": "The work needs kadima-tech/autopilot-web.", "unblock": "Link kadima-tech/autopilot-web.", "request": request }] })));
        assert_eq!(judged.verdict, "blocked");
        assert_eq!(judged.blockers[0].request, Some(request));
        let config = json!({ "kind": "config", "key": "STRIPE_API_KEY", "name": "Stripe API key", "purpose": "Charge cards", "scope": "project", "secret": true });
        let judged = outcome(snap(json!({ "gaps": [{ "kind": "credential", "summary": "No Stripe key.", "unblock": "Supply the key.", "request": config }] })));
        assert_eq!(judged.verdict, "blocked");
        assert_eq!(judged.blockers[0].request, Some(config));
        let misfit = snap(json!({ "gaps": [{ "kind": "decision", "summary": "Which one?", "unblock": null, "request": { "kind": "repository", "forge": "github", "fullName": "a/b" } }] }));
        assert!(assess_discovery(&misfit).is_err(), "a request that does not fit its gap is refused");
    }

    #[test]
    fn the_target_is_the_only_repository_or_the_touched_one() {
        let judged = outcome(snap(json!({ "package": package(json!({ "repoId": null })) })));
        assert_eq!(judged.brief.unwrap().repo_name, "api");
        let judged = outcome(snap(json!({
            "package": package(json!({ "repoId": null })),
            "repositories": [repo(json!({})), web(json!({}))],
            "touches": [touch("repo_web", &[])],
        })));
        assert_eq!(judged.verdict, "ready");
        assert_eq!(judged.brief.unwrap().repo_id, "repo_web");
    }

    #[test]
    fn an_unread_repository_blocks_even_when_the_named_target_was_read() {
        let judged = outcome(snap(json!({ "repositories": [repo(json!({})), web(json!({ "read": "unreadable", "unreadReason": "The GitHub token was declined." }))] })));
        assert_eq!(judged.verdict, "blocked");
        let unreadable = judged.blockers.iter().find(|item| item.code == "repo_unreadable").unwrap();
        assert!(unreadable.summary.contains("web"));
        assert!(unreadable.unblock.as_deref().unwrap().contains("Grant read access to web"));
    }

    #[test]
    fn ci_on_main_is_a_note_and_contracts_on_the_target_block() {
        let red = outcome(snap(json!({ "repositories": [repo(json!({ "ci": "red" }))] })));
        assert_eq!(red.verdict, "ready");
        assert!(red.brief.unwrap().risks.iter().any(|risk| risk.contains("api") && risk.contains("red")));
        assert!(red.blockers.is_empty());
        let unread = outcome(snap(json!({ "repositories": [repo(json!({ "ci": "unknown" }))] })));
        assert!(unread.brief.unwrap().risks.iter().any(|risk| risk.contains("could not be read")));
        let elsewhere = outcome(snap(json!({ "repositories": [repo(json!({})), web(json!({ "ci": "red" }))] })));
        assert!(elsewhere.brief.unwrap().risks.iter().any(|risk| risk.contains("web") && risk.contains("red")));
        assert_eq!(outcome(snap(json!({ "repositories": [repo(json!({ "ci": "none", "contracts": "none" }))] }))).verdict, "ready");
        let pending = outcome(snap(json!({ "repositories": [repo(json!({ "ci": "pending" }))] })));
        assert!(pending.brief.unwrap().risks.iter().any(|risk| risk.contains("has not finished")));
        let broken = outcome(snap(json!({ "repositories": [repo(json!({ "contracts": "broken" }))] })));
        assert_eq!(broken.verdict, "blocked");
        assert_eq!(broken.blockers[0].code, "contracts_broken");
    }

    #[test]
    fn dependencies_block_or_are_named_on_the_brief() {
        let dependency = |blocks: bool| json!({ "dependencies": [{ "id": "ptask_9", "title": "Auth tokens", "kind": "ticket", "blocks": blocks, "repoId": null }] });
        let blocked = outcome(snap(dependency(true)));
        assert_eq!(blocked.verdict, "blocked");
        assert!(blocked.headline.contains("Auth tokens"));
        assert!(blocked.blockers[0].unblock.as_deref().unwrap().contains("Finish Auth tokens"));
        assert_eq!(outcome(snap(dependency(false))).brief.unwrap().related, ["Auth tokens"]);
    }

    #[test]
    fn designs_block_until_approved_and_an_open_question_needs_a_person() {
        assert_eq!(outcome(snap(json!({ "design": { "status": "missing" } }))).blockers[0].code, "design_missing");
        let pending = outcome(snap(json!({ "design": { "status": "in_progress", "designTaskId": "ptask_d", "designTaskTitle": "Queue layout", "stage": "critique" } })));
        assert!(pending.headline.contains("Queue layout"));
        assert_eq!(outcome(snap(json!({ "design": { "status": "unknown" } }))).verdict, "needs_human");
        assert_eq!(outcome(snap(json!({ "design": { "status": "approved" } }))).verdict, "ready");
        assert_eq!(outcome(snap(json!({ "design": { "status": "skipped" } }))).verdict, "ready");
    }

    #[test]
    fn a_credential_with_an_unblock_blocks_and_a_decision_needs_a_person() {
        let credential = outcome(snap(json!({ "gaps": [{ "kind": "credential", "summary": "GitHub is not connected.", "unblock": "Connect GitHub on the project's Integrations tab." }] })));
        assert_eq!((credential.verdict, credential.blockers[0].code.as_str()), ("blocked", "credential"));
        let decision = outcome(snap(json!({ "gaps": [{ "kind": "decision", "summary": "Ship the queue before or after the rewrite?", "unblock": null }] })));
        assert_eq!(decision.verdict, "needs_human");
        assert_eq!(decision.questions, ["Ship the queue before or after the rewrite?"]);
    }

    #[test]
    fn work_in_two_repositories_becomes_one_package_per_repository() {
        let judged = outcome(snap(json!({
            "package": package(json!({ "repoId": null })),
            "repositories": [repo(json!({})), web(json!({}))],
            "touches": [touch("repo_api", &[]), touch("repo_web", &["repo_api"])],
        })));
        assert_eq!(judged.verdict, "split");
        let children = judged.children.unwrap();
        assert_eq!(children.iter().map(|child| (child.repo_name.clone(), child.depends_on.clone())).collect::<Vec<_>>(), [
            ("api".to_string(), vec![]),
            ("web".to_string(), vec![children[0].title.clone()])
        ]);
    }

    fn proposed(title: &str, repo_id: &str, depends: &[&str]) -> Value {
        json!({ "title": title, "summary": format!("{title}."), "risk": format!("{title} risk."), "repoId": repo_id, "dependsOn": depends })
    }

    #[test]
    fn an_explicit_proposal_is_the_split_and_must_name_known_repositories_and_cover_every_touch() {
        let judged = outcome(snap(json!({ "proposal": { "reason": "The migration and the reader can land apart.", "packages": [
            proposed("Write the new table", "repo_api", &[]),
            proposed("Read from the new table", "repo_api", &["Write the new table"]),
        ] } })));
        assert_eq!(judged.verdict, "split");
        assert_eq!(judged.headline, "The migration and the reader can land apart.");
        assert_eq!(judged.children.unwrap()[1].depends_on[0], "Write the new table");

        let missing = outcome(snap(json!({ "proposal": { "reason": "Split.", "packages": [proposed("Api", "repo_api", &[]), proposed("Missing", "repo_other", &[])] } })));
        assert_eq!((missing.verdict, missing.blockers[0].code.as_str()), ("blocked", "repo_missing"));

        let partial = outcome(snap(json!({
            "repositories": [repo(json!({})), web(json!({}))],
            "touches": [touch("repo_api", &[]), touch("repo_web", &[])],
            "proposal": { "reason": "Only api.", "packages": [proposed("One", "repo_api", &[]), proposed("Two", "repo_api", &[])] },
        })));
        assert_eq!(partial.verdict, "needs_human");
        assert!(partial.headline.contains("does not cover web"));
    }

    #[test]
    fn a_repository_gap_without_the_exact_repository_says_how_it_was_searched() {
        let by_name = snap(json!({ "gaps": [{ "kind": "repository", "summary": "The veed-sdk repo isn't linked to this project.", "unblock": "Link veed-sdk." }] }));
        let refused = assess_discovery(&by_name).unwrap_err();
        assert!(refused.contains("`tried`") && refused.contains("never missing from its name alone"), "{refused}");
        let searched = snap(json!({ "gaps": [{
            "kind": "repository",
            "summary": "The SDK release process lives outside the project.",
            "unblock": "Give the project's GitHub account access to the owner of the SDK repositories.",
            "tried": ["gh search repos veed-sdk: no results", "gh repo view veedstudio/veed-sdk: not found"],
        }] }));
        let judged = outcome(searched);
        assert_eq!(judged.verdict, "blocked");
        assert!(judged.blockers[0].summary.ends_with("Tried: gh search repos veed-sdk: no results; gh repo view veedstudio/veed-sdk: not found."), "{}", judged.blockers[0].summary);
        assert!(DISCOVERY_INSTRUCTIONS.contains("never missing or unreadable from its name alone"));
    }

    #[test]
    fn the_target_must_be_clear_and_exist() {
        let ambiguous = outcome(snap(json!({ "package": package(json!({ "repoId": null })), "repositories": [repo(json!({})), web(json!({}))] })));
        assert_eq!(ambiguous.verdict, "needs_human");
        assert!(ambiguous.headline.contains("api, web"));
        let missing = outcome(snap(json!({ "package": package(json!({ "repoId": null, "requestedRepoName": "billing" })) })));
        assert_eq!(missing.verdict, "blocked");
        assert!(missing.headline.contains("billing"));
        let none = outcome(snap(json!({ "package": package(json!({ "repoId": null })), "repositories": [] })));
        assert_eq!((none.verdict, none.blockers[0].code.as_str()), ("blocked", "repo_absent"));
    }

    #[test]
    fn a_bug_is_blocked_until_it_is_reproduced_and_the_brief_keeps_the_reproduction() {
        let bug = package(json!({ "bug": true }));
        assert_eq!(outcome(snap(json!({ "package": bug }))).blockers[0].code, "bug_unreproduced");
        let ready = outcome(snap(json!({ "package": bug, "reproduction": { "how": "test", "target": null, "command": "pnpm test", "observed": "expected 1, got 0" } })));
        assert_eq!(ready.verdict, "ready");
        assert_eq!(ready.brief.unwrap().reproduction.unwrap().command, "pnpm test");
    }

    #[test]
    fn the_same_ticket_and_overlapping_paths_block_and_another_worker_in_the_repository_does_not() {
        let conflict = |kind: &str| json!({ "conflicts": [{ "id": "ws_1", "title": "Docs", "kind": kind, "repoId": "repo_api", "summary": "Busy." }] });
        assert_eq!(outcome(snap(conflict("same_ticket"))).verdict, "blocked");
        assert_eq!(outcome(snap(conflict("overlapping_paths"))).blockers[0].code, "conflict");
        let shared = outcome(snap(conflict("same_repo")));
        assert_eq!(shared.verdict, "ready");
        assert_eq!(shared.brief.unwrap().related, ["Docs"]);
    }

    #[test]
    fn an_unread_repository_still_blocks_and_red_ci_stays_a_note_beside_the_withheld_split() {
        let judged = outcome(snap(json!({
            "package": package(json!({ "repoId": null })),
            "repositories": [repo(json!({ "ci": "red" })), web(json!({ "read": "not_tried" }))],
            "touches": [touch("repo_api", &[]), touch("repo_web", &[])],
            "questions": ["Which queue library?"],
        })));
        assert_eq!(judged.verdict, "blocked");
        assert!(!judged.blockers.iter().any(|item| item.code == "ci_red"));
        assert!(judged.reasons.iter().any(|item| item.code == "ci_red" && item.effect == "note"));
        assert!(judged.questions.contains(&"Which queue library?".to_string()));
        assert_eq!(judged.withheld_split.map(|split| split.len()), Some(2));
    }

    #[test]
    fn an_unreadable_item_names_what_a_person_can_supply() {
        let blocked = outcome(snap(json!({ "couldNotInspect": ["the staging queue"] })));
        let unblock = blocked.blockers[0].unblock.clone().unwrap();
        assert!(unblock.contains("the staging queue") && unblock.contains("computer, system or account"), "{unblock}");
        let gap = json!([{ "kind": "credential", "summary": "Needs the queue key.", "unblock": "Store QUEUE_KEY." }]);
        let covered = outcome(snap(json!({ "couldNotInspect": ["the staging queue"], "gaps": gap })));
        let item = covered.blockers.iter().find(|item| item.code == "could_not_inspect").unwrap();
        assert_eq!(item.unblock, None, "the gap already says what to grant");
        let missing = crate::plugins::discovery::stored_record(&covered, false, &[], "now")["missingAccess"].clone();
        assert_eq!(missing, json!("Store QUEUE_KEY."));
    }

    #[test]
    fn a_design_ticket_is_not_judged_as_engineering_work() {
        let judged = outcome(snap(json!({ "package": package(json!({ "kind": "design" })) })));
        assert_eq!(judged.verdict, "needs_human");
        assert_eq!(judged.reasons.len(), 1);
        assert_eq!(judged.reasons[0].code, "design_ticket");
    }

    #[test]
    fn a_ready_package_needs_a_brief_and_an_inspection() {
        assert_eq!(outcome(snap(json!({ "summary": "" }))).blockers[0].code, "brief_missing");
        assert!(outcome(snap(json!({ "inspected": [] }))).blockers.iter().any(|item| item.code == "uninspected"));
        assert_eq!(outcome(snap(json!({ "couldNotInspect": ["the staging queue"] }))).verdict, "blocked");
    }

    #[test]
    fn a_cyclic_split_needs_a_person() {
        let judged = outcome(snap(json!({
            "repositories": [repo(json!({})), web(json!({}))],
            "touches": [touch("repo_api", &["repo_web"]), touch("repo_web", &["repo_api"])],
        })));
        assert_eq!(judged.verdict, "needs_human");
        assert_eq!(judged.reasons.iter().find(|item| item.effect == "needs_human").unwrap().code, "split_cycle");
    }

    #[test]
    fn malformed_input_is_an_error_rather_than_a_verdict() {
        assert!(assess_discovery(&snap(json!({ "package": package(json!({ "title": "  " })) }))).is_err());
        assert!(assess_discovery(&snap(json!({ "repositories": [repo(json!({})), repo(json!({}))] }))).unwrap_err().contains("listed twice"));
        let one = snap(json!({ "proposal": { "reason": "Only one.", "packages": [proposed("Only", "repo_api", &[])] } }));
        assert!(assess_discovery(&one).unwrap_err().contains("at least two"));
        assert_eq!(assess_discovery(&snap(json!({}))), assess_discovery(&snap(json!({}))), "the same snapshot judges the same way twice");
    }

    #[test]
    fn the_instructions_tell_the_agent_to_read_every_repository_and_not_to_implement() {
        let text = DISCOVERY_INSTRUCTIONS.to_lowercase();
        assert!(text.contains("every repository") && text.contains("do not implement") && text.contains("choose the verdict"));
    }

    #[test]
    fn materially_different_approaches_are_options_after_a_block_a_question_or_a_split() {
        let options = json!([
            { "title": "Runbook", "changes": "Marks it applied.", "manualSteps": ["Run migrate resolve"], "repositories": [], "size": "small", "risk": "", "violates": [] },
            { "title": "Resolve mode", "changes": "Adds a resolve mode.", "manualSteps": [], "repositories": [], "size": "medium", "risk": "", "violates": [] },
        ]);
        let offered = outcome(snap(json!({ "options": options })));
        assert_eq!(offered.verdict, "options");
        assert_eq!(offered.options.as_ref().map(Vec::len), Some(2));
        assert_eq!(offered.options.unwrap()[0]["manualSteps"], json!(["Run migrate resolve"]));
        assert!(offered.brief.is_none(), "nothing is handed to engineering before the choice");
        assert_eq!(outcome(snap(json!({ "options": options, "couldNotInspect": ["the queue"] }))).verdict, "blocked");
        assert_eq!(outcome(snap(json!({ "options": options, "questions": ["Which queue?"] }))).verdict, "needs_human");
        assert_eq!(outcome(snap(json!({ "options": [options[0]] }))).verdict, "ready", "one approach is no choice");
        assert!(assess_discovery(&snap(json!({ "options": [{ "title": "No size" }, options[1]] }))).is_err());
    }
}
