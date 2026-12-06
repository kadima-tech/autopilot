//! A design review's current-product grounding pack: as a design turn's
//! lease reads it, and as the stage engine ensures one and attaches it to an
//! artifact. Port of `normalizeDesignGrounding`, `deliverDesignGrounding`,
//! `ensureDesignGrounding`, `unavailableDesignGrounding`,
//! `requestedGroundingScreens`, `attachGroundingToArtifact` and the collector
//! (`createDesignGroundingCollector` with `playbookScreenCapture` for a pass
//! with no workstream) in `apps/plugin-host/src/domain/design-grounding.ts`, which
//! keeps its copy for the TypeScript plugin host and the canvas plugin.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use autopilot_contracts::design_review::DesignGrounding;
use autopilot_contracts::js;
use autopilot_contracts::schema::Contract;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::domain::attachments::attachment_payloads;
use crate::domain::checkout_provisioning as provisioning;
use crate::domain::worker_hub::{ExecRequest, WorkerHub, WORKSPACE_EXEC_TIMEOUT_MS};

/// `normalizeDesignGrounding`: a stored pack, or `None` for an empty or corrupted one.
pub fn normalize_design_grounding(value: &Value) -> Option<Value> {
    let raw = crate::db::stored_json(value);
    if raw.as_object().is_none_or(|map| map.is_empty()) {
        return None;
    }
    DesignGrounding::schema().parse(&raw).ok()
}

/// The pack's screenshots as model input, and the prompt text naming them.
pub struct GroundingDelivery {
    pub images: Vec<Value>,
    pub note: String,
}

/// `deliverDesignGrounding`: read the pack's captured screens from the
/// attachment store and say exactly which are attached; a screen that cannot
/// be read is named as missing.
pub async fn deliver_design_grounding(db: &PgPool, data_dir: &Path, grounding: Option<&Value>, exclude: &HashSet<String>) -> sqlx::Result<GroundingDelivery> {
    let Some(grounding) = grounding else {
        return Ok(GroundingDelivery {
            images: Vec::new(),
            note: "\nCurrent-product grounding: NONE. No screenshots or references were supplied. Any proposal is provisional and must say it is not based on the current app; do not present invented UI as existing.".into(),
        });
    };
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let captured: Vec<&Value> = grounding["screens"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|screen| screen["captured"] == Value::Bool(true) && screen["attachmentId"].as_str().is_some_and(|id| !id.is_empty()))
        .collect();
    let ids: Vec<String> = captured.iter().map(|screen| text(screen, "attachmentId")).filter(|id| !exclude.contains(id)).collect();
    let payloads = attachment_payloads(db, data_dir, &ids).await?;
    let by_id: HashMap<&str, &Value> = payloads.iter().map(|payload| (payload["id"].as_str().unwrap_or_default(), payload)).collect();
    let short_commit = grounding["provenance"]["shortCommit"].as_str().unwrap_or("unknown commit");
    let mut lines = Vec::new();
    let mut unreadable = Vec::new();
    for screen in &captured {
        let id = text(screen, "attachmentId");
        let (name, route) = (text(screen, "name"), text(screen, "route"));
        match by_id.get(id.as_str()) {
            Some(payload) => lines.push(format!("- image \"{}\": {name} ({route}) at {short_commit}", payload["name"].as_str().unwrap_or_default())),
            None if !exclude.contains(&id) => unreadable.push(format!("{name} ({route})")),
            None => {}
        }
    }
    let mut missing: Vec<String> = grounding["missing"].as_array().into_iter().flatten().map(|entry| text(entry, "detail")).collect();
    missing.extend(unreadable.iter().map(|name| format!("Screenshot for {name} was captured but could not be read from storage, so it is not attached.")));
    let provisional = grounding["provisional"] == Value::Bool(true) || !unreadable.is_empty();
    let parts = [
        format!(
            "\nCurrent-product grounding (commit {}). Attached screenshots of the current app, in order:",
            grounding["provenance"]["commit"].as_str().unwrap_or("unknown")
        ),
        if lines.is_empty() { "- none attached".into() } else { lines.join("\n") },
        "Existing components, tokens and conventions are in the grounding pack in the context JSON; reuse them.".into(),
        if missing.is_empty() {
            String::new()
        } else {
            format!("Missing grounding (state this in the artifact):\n{}", missing.iter().map(|line| format!("- {line}")).collect::<Vec<_>>().join("\n"))
        },
        if provisional { "Grounding is incomplete: keep the proposal provisional and ask for the missing input.".into() } else { String::new() },
    ];
    let note = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
    Ok(GroundingDelivery { images: payloads, note })
}

/// `unique`: trimmed, first spelling kept, case-insensitively distinct.
fn unique<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let trimmed = js::trim(value);
        let key = trimmed.to_lowercase();
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        out.push(trimmed.to_string());
    }
    out
}

fn slug(value: &str) -> String {
    static NON_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^a-z0-9]+").expect("pattern"));
    let lowered = NON_WORD.replace_all(&value.to_lowercase(), "-").to_string();
    let trimmed = js::truncate(lowered.trim_matches('-'), 60);
    if trimmed.is_empty() { "screen".into() } else { trimmed }
}

fn strings(value: &Value) -> Vec<&str> {
    value.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

/// `unavailableDesignGrounding`: the deterministic pack for when nothing can be captured.
pub fn unavailable_design_grounding(title: &str, missing: Vec<Value>, notes: &[&str]) -> Value {
    let note = format!("Grounding was not captured for \"{title}\".");
    json!({
        "status": "unavailable",
        "provenance": null,
        "requestedScreens": [],
        "screens": [],
        "components": [],
        "tokens": [],
        "conventions": [],
        "missing": missing,
        "provisional": true,
        "notes": unique(notes.iter().copied().chain([note.as_str()])),
    })
}

/// The pack a stage runs on when none could be attached to its review.
pub fn no_pack_grounding(title: &str) -> Value {
    unavailable_design_grounding(title, vec![json!({ "kind": "commit", "detail": "No grounding pack could be attached to this design review." })], &[])
}

struct RequestedScreen {
    name: String,
    route: String,
    /// Button labels to click after navigating, for state-routed apps.
    clicks: Vec<String>,
    missing: Option<String>,
}

/// An optional trailing click recipe: `name -> /route [Design > Open]`.
fn split_click_recipe(value: &str) -> (String, Vec<String>) {
    static RECIPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\s*$").expect("pattern"));
    match RECIPE.captures(value) {
        Some(found) => (
            js::trim(&value[..found.get(0).map_or(0, |all| all.start())]).to_string(),
            found[1].split('>').map(js::trim).filter(|step| !step.is_empty()).map(str::to_string).collect(),
        ),
        None => (value.to_string(), Vec::new()),
    }
}

/// `requestedGroundingScreens`: a route is capturable; a named state without one is a missing entry.
fn requested_grounding_screens(context: &Value) -> Vec<RequestedScreen> {
    static ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://|/)").expect("pattern"));
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)\s*(?:->|:|\|)\s*(/.*|https?://.*)$").expect("pattern"));
    let mut out: Vec<RequestedScreen> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |name: String, route: String, clicks: Vec<String>, missing: Option<String>| {
        if seen.insert(format!("{}|{route}|{}", name.to_lowercase(), clicks.join(">").to_lowercase())) {
            out.push(RequestedScreen { name, route, clicks, missing });
        }
    };
    for entry in strings(&context["screens"]) {
        let value = js::trim(entry);
        if value.is_empty() {
            continue;
        }
        if ABSOLUTE.is_match(value) {
            let (route, clicks) = split_click_recipe(value);
            add(route.clone(), route, clicks, None);
            continue;
        }
        if let Some(split) = SPLIT.captures(value) {
            let (route, clicks) = split_click_recipe(js::trim(&split[2]));
            let name = js::trim(&split[1]);
            add(if name.is_empty() { route.clone() } else { name.to_string() }, route, clicks, None);
            continue;
        }
        let detail = format!("Screen \"{value}\" has no route or URL, so it could not be captured. Name a route for it (for example \"{value} -> /settings\").");
        add(value.to_string(), String::new(), Vec::new(), Some(detail));
    }
    let route = js::trim(context["route"].as_str().unwrap_or_default());
    if !route.is_empty() {
        let (route, clicks) = split_click_recipe(route);
        add("Current route".into(), route, clicks, None);
    }
    if out.is_empty() {
        out.push(RequestedScreen { name: "Product entry point".into(), route: "/".into(), clicks: Vec::new(), missing: None });
    }
    out
}

fn screen_id(screen: &RequestedScreen) -> String {
    format!("screen-{}-{}", slug(&screen.name), slug(if screen.route.is_empty() { "no-route" } else { &screen.route }))
}

fn requested_json(requested: &[RequestedScreen]) -> Value {
    Value::Array(requested.iter().map(|screen| json!({ "name": screen.name, "route": screen.route })).collect())
}

/// A missing screen entry, with its route when it has one.
fn missing_screen(detail: String, route: &str) -> Value {
    let mut entry = json!({ "kind": "screen", "detail": detail });
    if !route.is_empty() {
        entry["route"] = json!(route);
    }
    entry
}

/// `missingCollectorGrounding`: the pack when no collector ran.
fn missing_collector_grounding(context: &Value) -> Value {
    let requested = requested_grounding_screens(context);
    let missing = missing_with_screens(
        json!({ "kind": "commit", "detail": "No current-product grounding was captured: the design pass did not have a repository commit to name." }),
        &requested,
        "could not be captured.",
    );
    json!({
        "status": "unavailable",
        "provenance": null,
        "requestedScreens": requested_json(&requested),
        "screens": requested.iter().map(|screen| json!({
            "id": screen_id(screen),
            "name": screen.name,
            "route": screen.route,
            "url": null,
            "attachmentId": null,
            "alt": format!("{} at {}", screen.name, if screen.route.is_empty() { "an unnamed route" } else { &screen.route }),
            "captured": false,
            "missingReason": screen.missing.clone().unwrap_or_else(|| "No screenshot backend was available for this pass.".into()),
        })).collect::<Vec<_>>(),
        "components": [],
        "tokens": [],
        "conventions": [],
        "missing": missing,
        "provisional": true,
        "notes": ["This artifact names what is missing instead of inventing the current UI. Start the pass with a repository and a reachable product URL to ground it."],
    })
}

/// The commit entry, each requested screen's (its own reason, else `Screen "…" <fallback>`), and the inventory's.
fn missing_with_screens(commit: Value, requested: &[RequestedScreen], fallback: &str) -> Vec<Value> {
    let mut missing = vec![commit];
    for screen in requested {
        missing.push(missing_screen(screen.missing.clone().unwrap_or_else(|| format!("Screen \"{}\" {fallback}", screen.name)), &screen.route));
    }
    missing.push(json!({ "kind": "component", "detail": "No component, token or convention inventory was captured." }));
    missing
}

/// `ensureDesignGrounding`: the review's stored pack, else a new one stored
/// on the review. With `collector` (the hub, when this server owns the runs
/// and the plugins) a pack that captured nothing is collected again; without
/// one a missing pack is the deterministic one naming what is missing.
pub async fn ensure_design_grounding(db: &PgPool, review_id: &str, collector: Option<&WorkerHub>) -> anyhow::Result<Option<Value>> {
    let Some(row) = sqlx::query("select project_id, title, grounding, context from design_reviews where id = $1").bind(review_id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let stored: Option<Value> = row.try_get("grounding")?;
    let existing = stored.as_ref().and_then(normalize_design_grounding);
    if let Some(existing) = existing.filter(|existing| !(collector.is_some() && existing["status"] == "unavailable")) {
        return Ok(Some(existing));
    }
    let context = row.try_get::<Option<Value>, _>("context")?.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null);
    let as_list = |key: &str| -> Value {
        match &context[key] {
            Value::Array(items) => Value::Array(items.iter().map(|item| json!(js::to_string(Some(item)).unwrap_or_else(|| "null".into()))).collect()),
            _ => json!([]),
        }
    };
    let normalized = json!({
        "route": context["route"].as_str().unwrap_or_default(),
        "components": as_list("components"),
        "screens": as_list("screens"),
        "patterns": as_list("patterns"),
        "evidence": context["evidence"].as_str().unwrap_or_default(),
    });
    let title = row.try_get::<Option<String>, _>("title")?.unwrap_or_else(|| "null".into());
    let grounding = match collector {
        Some(hub) => {
            let project_id = row.try_get::<Option<String>, _>("project_id")?.unwrap_or_default();
            match collect(hub, &project_id, &normalized).await {
                Ok(grounding) => grounding,
                Err(err) => unavailable_design_grounding(
                    &title,
                    vec![json!({ "kind": "runtime", "detail": format!("The grounding collector failed: {err:#}") })],
                    &["No current-project evidence was captured because the collector failed."],
                ),
            }
        }
        None => missing_collector_grounding(&normalized),
    };
    sqlx::query("update design_reviews set grounding = $2::jsonb where id = $1").bind(review_id).bind(&grounding).execute(db).await?;
    Ok(Some(grounding))
}

/* ------------------------------------------------------------------ */
/* Collecting a pack                                                   */
/* ------------------------------------------------------------------ */

const SCREEN_WIDTH: u32 = 1440;
const SCREEN_HEIGHT: u32 = 900;
const MAX_TREE_FILES: usize = 20000;
/// A first build of a native app can take minutes before its frame is captured.
const RUNTIME_CAPTURE_TIMEOUT_MS: u64 = 10 * 60_000;
const COMMAND_CAPTURE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Unset by default, so a pass with no sources reports missing evidence instead of assuming a product.
fn configured_source(name: &str) -> String {
    std::env::var(name).map(|value| js::trim(&value).to_string()).unwrap_or_default()
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("static pattern")
}

/// Layout and interaction conventions, each with the evidence a component's source shows for it.
type Signal = Box<dyn Fn(&str) -> Option<&'static str> + Send + Sync>;

static CONVENTION_SIGNALS: LazyLock<Vec<(&'static str, Signal)>> = LazyLock::new(|| {
    let class = |name: &'static str| pattern(&format!(r#"className=(?:"|'|\{{`)[^"'`]*(?-u:\b)(?:{name})(?-u:\b)"#));
    let (btn, hint, tag) = (class("btn"), class("hint"), class("tag|pill"));
    vec![
        ("Primary and secondary actions use the shared .btn variants", Box::new(move |s: &str| btn.is_match(s).then_some("Uses .btn with primary/tiny variants rather than a bespoke button.")) as Signal),
        ("Tabs use .tabs-strip with role=tab", Box::new(|s: &str| s.contains("tabs-strip").then_some("Uses the shared tab strip and aria-selected."))),
        ("Ticket and detail sections use .task-page-panel", Box::new(|s: &str| s.contains("task-page-panel").then_some("Groups ticket sections in .task-page-panel."))),
        ("Status is text plus a .status-dot, never colour alone", Box::new(|s: &str| s.contains("status-dot").then_some("Pairs a .status-dot with a text label."))),
        ("Errors surface through .banner with role=alert", Box::new(|s: &str| s.contains("banner").then_some("Shows errors and notices in the shared .banner."))),
        ("Empty states use .empty-note", Box::new(|s: &str| s.contains("empty-note").then_some("Explains an empty surface with .empty-note."))),
        ("Secondary copy uses .hint", Box::new(move |s: &str| hint.is_match(s).then_some("Keeps supporting copy in .hint rather than new type styles."))),
        ("Badges use .tag and .pill", Box::new(move |s: &str| tag.is_match(s).then_some("Uses .tag/.pill for compact status labels."))),
    ]
});

fn short_commit(commit: &str) -> &str {
    &commit[..commit.len().min(7)]
}

fn component_name_from_path(file: &str) -> String {
    static EXTENSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\.(tsx|ts|jsx|js|rs)$"));
    EXTENSION.replace(basename(file), "").into_owned()
}

/// `discoverComponentFiles`: the usual component layouts, when none is configured.
fn discover_component_files(tree: &[String]) -> Vec<String> {
    static FILE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(?:^|/)(?:components|ui/src)/[^/]+\.(?:tsx|rs)$"));
    static SKIP: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(?:^|/)(?:lib|mod|main|theme|tests?)\.rs$|\.(?:test|spec)\.tsx$"));
    tree.iter().filter(|file| FILE.is_match(file) && !SKIP.is_match(file) && !file.contains("node_modules/")).cloned().collect()
}

/// `discoverTokenSource`: a tokens stylesheet first, else a theme or styles one.
fn discover_token_source(tree: &[String]) -> String {
    static FILE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(?:tokens?|theme|styles?|variables)\.css$"));
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)tokens?\.css$"));
    let candidates: Vec<&String> = tree.iter().filter(|file| FILE.is_match(file) && !file.contains("node_modules/")).collect();
    candidates.iter().find(|file| TOKENS.is_match(file)).or(candidates.first()).map(|file| file.to_string()).unwrap_or_default()
}

fn inventory_tokens(css: &str, source: &str) -> Vec<Value> {
    static ROOT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?is):root\s*\{(.*?)\}"));
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(--[a-z0-9-]+)\s*:\s*([^;}\n]+);"));
    let root = ROOT.captures(css).and_then(|found| found.get(1)).map_or(css, |found| found.as_str());
    let mut seen = HashSet::new();
    TOKEN
        .captures_iter(root)
        .filter_map(|found| {
            let name = js::trim(&found[1]).to_string();
            seen.insert(name.clone()).then(|| json!({ "name": name, "value": js::truncate(js::trim(&found[2]), 500), "source": source }))
        })
        .collect()
}

fn app_shell_components(source: &str) -> Vec<String> {
    static IMPORT: LazyLock<Regex> = LazyLock::new(|| pattern(r#"from\s+["']\./components/([A-Za-z0-9_]+)["']"#));
    unique(IMPORT.captures_iter(source).filter_map(|found| found.get(1)).map(|found| found.as_str()))
}

async fn read_file_at(repo: &Path, commit: &str, file: &str) -> Result<String, String> {
    crate::domain::repo_manager::git(&["-C", &repo.to_string_lossy(), "show", &format!("{commit}:{file}")]).await
}

struct Inventory {
    components: Vec<Value>,
    tokens: Vec<Value>,
    conventions: Vec<Value>,
    missing: Vec<Value>,
    notes: Vec<String>,
}

/// `collectInventory`: the components, tokens and conventions the repository holds at a commit.
async fn collect_inventory(repo: &Path, commit: &str, context: &Value) -> Inventory {
    let short = short_commit(commit);
    let mut inventory = Inventory { components: Vec::new(), tokens: Vec::new(), conventions: Vec::new(), missing: Vec::new(), notes: Vec::new() };
    let tree = match crate::domain::repo_manager::git(&["-C", &repo.to_string_lossy(), "ls-tree", "-r", "--name-only", commit]).await {
        Ok(out) => out.split('\n').map(js::trim).filter(|line| !line.is_empty()).map(str::to_string).collect::<Vec<_>>(),
        Err(err) => {
            inventory.missing.push(json!({ "kind": "component", "detail": format!("The repository tree at {short} could not be read: {err}") }));
            inventory.missing.push(json!({ "kind": "token", "detail": format!("The repository tree at {short} could not be read, so tokens were not captured.") }));
            return inventory;
        }
    };
    let capped = &tree[..tree.len().min(MAX_TREE_FILES)];
    let token_source = Some(configured_source("AUTOPILOT_GROUNDING_TOKEN_SOURCE")).filter(|source| !source.is_empty()).unwrap_or_else(|| discover_token_source(capped));
    let app_shell_source = configured_source("AUTOPILOT_GROUNDING_APP_SOURCE");
    let component_dir = configured_source("AUTOPILOT_GROUNDING_COMPONENT_DIR");
    let component_files: Vec<String> = if component_dir.is_empty() {
        discover_component_files(capped)
    } else {
        capped.iter().filter(|file| file.starts_with(&format!("{component_dir}/")) && file.to_lowercase().ends_with(".tsx")).cloned().collect()
    };
    let named = strings(&context["components"]);
    let declared: HashSet<String> = named.iter().map(|name| normalize_name(name)).filter(|name| !name.is_empty()).collect();
    let mut selected: Vec<String> = Vec::new();
    let select = |file: &String, selected: &mut Vec<String>| {
        if !selected.contains(file) {
            selected.push(file.clone());
        }
    };
    for file in &component_files {
        if declared.contains(&normalize_name(&component_name_from_path(file))) {
            select(file, &mut selected);
        }
    }
    if selected.is_empty() {
        let app_source = if app_shell_source.is_empty() { String::new() } else { read_file_at(repo, commit, &app_shell_source).await.unwrap_or_default() };
        for name in app_shell_components(&app_source) {
            if let Some(file) = component_files.iter().find(|candidate| component_name_from_path(candidate) == name) {
                select(file, &mut selected);
            }
        }
        if selected.is_empty() {
            for file in component_files.iter().take(60) {
                select(file, &mut selected);
            }
        }
        if !app_source.is_empty() {
            let detail = if named.is_empty() {
                "No components were named on the ticket; the inventory covers the app shell only.".to_string()
            } else {
                format!("None of the named components ({}) were found at {short}; the inventory covers the app shell instead.", named.join(", "))
            };
            inventory.missing.push(json!({ "kind": "component", "detail": detail }));
        }
    }
    let mut conventions: Vec<(String, Value)> = Vec::new();
    for file in &selected {
        match read_file_at(repo, commit, file).await {
            Ok(source) => {
                inventory.components.push(json!({ "name": component_name_from_path(file), "path": file }));
                for (name, test) in CONVENTION_SIGNALS.iter() {
                    if let Some(evidence) = test(&source) {
                        if !conventions.iter().any(|(seen, _)| seen == name) {
                            conventions.push((name.to_string(), json!({ "name": name, "evidence": format!("{file}: {evidence}") })));
                        }
                    }
                }
            }
            Err(_) => inventory.missing.push(json!({
                "kind": "component",
                "detail": format!("Component {} was in the tree but could not be read at {short}.", component_name_from_path(file)),
            })),
        }
    }
    if inventory.components.is_empty() {
        let detail = if component_dir.is_empty() {
            "No component directory is configured and none was found in the repository tree, so no component inventory was captured.".to_string()
        } else {
            format!("No components could be inventoried under {component_dir} at {short}.")
        };
        inventory.missing.push(json!({ "kind": "component", "detail": detail }));
    }
    if token_source.is_empty() {
        inventory.missing.push(json!({ "kind": "token", "detail": "No token source is configured, so no token inventory was captured." }));
    } else {
        match read_file_at(repo, commit, &token_source).await {
            Ok(css) => inventory.tokens = inventory_tokens(&css, &token_source),
            Err(_) => inventory.missing.push(json!({ "kind": "token", "detail": format!("The token source {token_source} could not be read at {short}.") })),
        }
        if inventory.tokens.is_empty() && !inventory.missing.iter().any(|entry| entry["kind"] == "token") {
            inventory.missing.push(json!({ "kind": "token", "detail": format!("No design tokens were found in {token_source} at {short}.") }));
        }
    }
    if conventions.is_empty() {
        inventory.missing.push(json!({ "kind": "convention", "detail": format!("No layout or interaction conventions were observed in the scoped components at {short}.") }));
    }
    if tree.len() > capped.len() {
        inventory.notes.push(format!("The repository tree was capped at {MAX_TREE_FILES} files for inventory."));
    }
    inventory.components.truncate(200);
    inventory.tokens.truncate(300);
    inventory.conventions = conventions.into_iter().map(|(_, convention)| convention).take(100).collect();
    inventory
}

/// `resolveCommit`: the primary repository's merged default-branch commit, with the mirror it is in.
async fn resolve_commit(repo: &sqlx::postgres::PgRow) -> anyhow::Result<Result<(Value, String), Value>> {
    let text = |column: &str| repo.try_get::<Option<String>, _>(column).ok().flatten();
    let repo_path = js::trim(&text("mirror_path").unwrap_or_default()).to_string();
    let default_branch = Some(js::trim(&text("default_branch").unwrap_or_else(|| "main".into())).to_string()).filter(|branch| !branch.is_empty()).unwrap_or_else(|| "main".into());
    let remote_url = text("remote_url");
    if repo_path.is_empty() {
        return Ok(Err(json!({ "kind": "commit", "detail": "The project has no repository checkout, so no merged commit could be named." })));
    }
    let mut candidates = Vec::new();
    if remote_url.is_some() {
        candidates.push(format!("refs/remotes/origin/{default_branch}"));
    }
    candidates.extend([format!("refs/heads/{default_branch}"), "HEAD".into()]);
    let mirror = Path::new(&repo_path);
    for candidate in candidates {
        if !crate::domain::repo_manager::has_ref(mirror, &candidate).await {
            continue;
        }
        let Ok(commit) = crate::domain::repo_manager::rev_parse(mirror, &candidate).await else { continue };
        let id: String = repo.try_get("id")?;
        let provenance = json!({
            "repository": { "id": id, "name": text("name").unwrap_or_else(|| id.clone()), "remoteUrl": remote_url, "defaultBranch": default_branch },
            "ref": candidate,
            "commit": commit,
            "shortCommit": short_commit(&commit),
            "capturedAt": crate::db::iso(chrono::Utc::now()),
            "runtimeUrl": null,
            "runtimeCommit": null,
            "commitMatchesRuntime": null,
        });
        return Ok(Ok((provenance, repo_path)));
    }
    let what = remote_url.as_deref().unwrap_or("the local repository");
    Ok(Err(json!({ "kind": "commit", "detail": format!("The merged commit for {what} ({default_branch}) could not be resolved.") })))
}

/// How a screen is screenshotted.
enum Capture {
    /// The playbook's command, run here in a checkout this server can see.
    Command { argv: Vec<String>, cwd: String },
    /// The playbook's command, on a connected computer in a checkout recorded there.
    Runtime { runtime_id: String, runtime_name: String, workstream_id: String, path: String, command: String },
    /// The playbook's command, in a checkout of the base branch an online computer prepares.
    BaseCheckout { repo_id: String, remote_url: String, base_branch: String, command: String },
    /// Headless Chrome on a running product's URL.
    Chrome(String),
}

impl Capture {
    fn needs_url(&self) -> bool {
        matches!(self, Capture::Chrome(_))
    }
}

/// `playbookScreenCapture` for a design pass (no workstream): the project's
/// own capture command, in the checkout this server sees, else one recorded on
/// an online computer, else one an online computer prepares of the base
/// branch. `None` when the playbook names no command.
async fn playbook_capture(hub: &WorkerHub, project_id: &str, repo_id: &str, source_path: Option<&str>, command: &str) -> anyhow::Result<(Option<Capture>, Option<String>)> {
    let db = hub.db();
    if let Some(source) = source_path.filter(|path| !path.is_empty() && Path::new(path).exists()) {
        let argv = autopilot_contracts::command_line::split_command_line(js::trim(command));
        return Ok(((!argv.is_empty()).then(|| Capture::Command { argv, cwd: source.to_string() }), None));
    }
    let missing = |detail: &str| Ok((None, Some(format!("The project's playbook names a screenshot command, but {detail}"))));
    let remote: Option<(Option<String>, Option<String>)> = sqlx::query_as("select remote_url, default_branch from repos where id = $1").bind(repo_id).fetch_optional(db).await?;
    let (remote_url, default_branch) = remote.unwrap_or_default();
    let online = hub.verify_runtimes().await?;
    let recorded: Vec<(String, String, Option<String>)> = sqlx::query_as(
        "select s.path, rt.id as runtime_id, rt.name as runtime_name from repo_local_sources s
           join runtimes rt on rt.machine_id = s.machine_id
          where s.repo_id = $1",
    )
    .bind(repo_id)
    .fetch_all(db)
    .await?;
    let prepared = || {
        let remote_url = remote_url.as_deref().map(js::trim).unwrap_or_default();
        if remote_url.is_empty() || !online.iter().any(|runtime| runtime.git && runtime.forge_workspace && runtime.checkout_on_demand) {
            return None;
        }
        let base_branch = default_branch.clone().filter(|branch| !branch.is_empty()).unwrap_or_else(|| "main".into());
        Some(Capture::BaseCheckout { repo_id: repo_id.to_string(), remote_url: remote_url.to_string(), base_branch, command: command.to_string() })
    };
    if recorded.is_empty() {
        if let Some(fallback) = prepared() {
            return Ok((Some(fallback), None));
        }
        return missing("no checkout of the repository is recorded on a computer that runs Autopilot, so there is nowhere to run it. Ask from a workstream, whose checkout is used, or choose the repository's folder in the project's settings on a computer with a runtime.");
    }
    for runtime in &online {
        if let Some((path, ..)) = recorded.iter().find(|(_, id, _)| *id == runtime.runtime_id) {
            // No workstream owns a recorded checkout; the project names the request.
            let capture = Capture::Runtime {
                runtime_id: runtime.runtime_id.clone(),
                runtime_name: runtime.name.clone(),
                workstream_id: project_id.to_string(),
                path: path.clone(),
                command: command.to_string(),
            };
            return Ok((Some(capture), None));
        }
    }
    if let Some(fallback) = prepared() {
        return Ok((Some(fallback), None));
    }
    let names = unique(recorded.iter().map(|(_, id, name)| name.as_deref().filter(|name| !name.is_empty()).unwrap_or(id)));
    missing(&format!("the computers with a checkout of the repository ({}) are not online, so it cannot run. Start Autopilot on one of them and try again.", names.join(", ")))
}

/// `createChromeScreenshotCapture`: the first headless Chrome found, or none.
fn chrome_capture() -> Option<Capture> {
    let configured = std::env::var("AUTOPILOT_CHROME_PATH").ok().filter(|path| !path.is_empty());
    let candidates = configured.into_iter().chain(
        [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/usr/bin/google-chrome",
            "/usr/bin/google-chrome-stable",
            "/usr/bin/chromium",
            "/usr/bin/chromium-browser",
        ]
        .map(str::to_string),
    );
    candidates.into_iter().find(|candidate| Path::new(candidate).exists()).map(Capture::Chrome)
}

/// One screen to screenshot.
/// One screen of the project's product, rendered by its playbook's capture
/// command (`playbookRenderer`), for an agent to rebuild from. The error is a
/// sentence the agent can act on.
pub async fn render_screen(hub: &WorkerHub, project_id: &str, screen: &str) -> Result<Vec<u8>, String> {
    let db = hub.db();
    let failed = |error: anyhow::Error| format!("{error:#}");
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await.map_err(|error| failed(error.into()))?.flatten();
    let playbook = crate::domain::project_playbook::project_playbook(&configuration.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null));
    let Some(command) = playbook.get("capture") else {
        return Err("This project's playbook has no screenshot command, so its screens cannot be rendered. Ask the user to add one (autopilot playbook set capture), or work from screenshots they attach.".into());
    };
    let repo: Option<(String, Option<String>)> = sqlx::query_as("select id, source_path from repos where project_id = $1 order by sort_order asc, created_at asc limit 1")
        .bind(project_id)
        .fetch_optional(db)
        .await
        .map_err(|error| failed(error.into()))?;
    let (repo_id, source) = repo.unwrap_or_default();
    let (capture, missing) = playbook_capture(hub, project_id, &repo_id, source.as_deref(), command).await.map_err(failed)?;
    let Some(capture) = capture else { return Err(missing.unwrap_or_else(|| "The project's screenshot command cannot run here.".into())) };
    capture.checked_png(hub, &Shot { url: screen, clicks: &[] }).await
}

struct Shot<'a> {
    url: &'a str,
    clicks: &'a [String],
}

impl Capture {
    /// The PNG for one screen, or why there is none.
    async fn capture(&self, hub: &WorkerHub, shot: &Shot<'_>) -> Result<Vec<u8>, String> {
        match self {
            Capture::Command { argv, cwd } => command_capture(argv, cwd, shot.url).await,
            Capture::Runtime { runtime_id, runtime_name, workstream_id, path, command } => {
                let target = CaptureTarget { runtime_id, runtime_name, workstream_id, where_: path, path: Some(path), checkout: None };
                capture_on_runtime(hub, &target, command, shot.url).await
            }
            Capture::BaseCheckout { repo_id, remote_url, base_branch, command } => base_checkout_capture(hub, repo_id, remote_url, base_branch, command, shot.url).await,
            Capture::Chrome(chrome) => chrome_screenshot(chrome, shot.url, shot.clicks).await.map_err(|err| format!("{err:#}")),
        }
    }

    /// The screen's PNG, refused when it holds no usable picture.
    async fn checked_png(&self, hub: &WorkerHub, shot: &Shot<'_>) -> Result<Vec<u8>, String> {
        let png = self.capture(hub, shot).await?;
        match crate::domain::png_evidence::png_problem(&png) {
            Some(problem) => Err(problem.to_string()),
            None => Ok(png),
        }
    }
}

/// A directory in the system temp directory, removed when dropped.
struct ScratchDir(std::path::PathBuf);

impl ScratchDir {
    fn new(prefix: &str) -> std::io::Result<ScratchDir> {
        let dir = std::env::temp_dir().join(format!("{prefix}{}", crate::domain::ids::random_uuid()));
        std::fs::create_dir_all(&dir)?;
        Ok(ScratchDir(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `createCommandScreenshotCapture`: the command run without a shell, `{out}` the PNG it writes, `{route}` and `{url}` the screen.
async fn command_capture(argv: &[String], cwd: &str, url: &str) -> Result<Vec<u8>, String> {
    let dir = ScratchDir::new("autopilot-grounding-").map_err(|err| err.to_string())?;
    let out = dir.path().join("screen.png");
    let values = HashMap::from([("out".to_string(), out.display().to_string()), ("route".to_string(), url.to_string()), ("url".to_string(), url.to_string())]);
    let filled = autopilot_contracts::command_line::fill_command_placeholders(argv, &values);
    let Some((bin, args)) = filled.split_first() else { return Err("the capture command is empty".into()) };
    let mut child = tokio::process::Command::new(bin)
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut stderr = child.stderr.take();
    let reading = async {
        let mut text = Vec::new();
        if let Some(stderr) = stderr.as_mut() {
            let _ = tokio::io::AsyncReadExt::read_to_end(stderr, &mut text).await;
        }
        text
    };
    let (status, stderr) = match tokio::time::timeout(COMMAND_CAPTURE_TIMEOUT, async { tokio::join!(child.wait(), reading) }).await {
        Ok((status, stderr)) => (status.ok().and_then(|status| status.code()), stderr),
        Err(_) => {
            let _ = child.kill().await;
            (None, Vec::new())
        }
    };
    if status != Some(0) {
        let text = String::from_utf8_lossy(&stderr);
        let tail = js::trim(&text[text.len().saturating_sub(500)..]).to_string();
        let code = status.map_or_else(|| "null".to_string(), |code| code.to_string());
        return Err(format!("the capture command exited with {code}{}", if tail.is_empty() { String::new() } else { format!(": {tail}") }));
    }
    tokio::fs::read(&out).await.map_err(|err| err.to_string())
}

struct CaptureTarget<'a> {
    runtime_id: &'a str,
    runtime_name: &'a str,
    workstream_id: &'a str,
    where_: &'a str,
    path: Option<&'a str>,
    checkout: Option<Value>,
}

/// `runCaptureOnRuntime`: the capture command on one computer, its PNG, or the computer's reason it has none.
async fn capture_on_runtime(hub: &WorkerHub, target: &CaptureTarget<'_>, command: &str, url: &str) -> Result<Vec<u8>, String> {
    let answer = hub
        .exec_in_workspace(ExecRequest {
            runtime_id: Some(target.runtime_id),
            workstream_id: target.workstream_id,
            action: "capture",
            command,
            workspace: target.path,
            workspace_on_runtime: target.path.is_some(),
            route: Some(url),
            timeout_ms: RUNTIME_CAPTURE_TIMEOUT_MS,
            checkout: target.checkout.clone(),
            on_progress: None,
        })
        .await;
    let data = answer.screenshot.as_ref().and_then(|shot| shot.get("data")).and_then(Value::as_str).filter(|data| !data.is_empty());
    match data {
        Some(data) if answer.ok => base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data.as_bytes()).map_err(|err| err.to_string()),
        _ => {
            let output = answer.output.unwrap_or_default();
            let lines: Vec<&str> = js::trim(&output).split('\n').filter(|line| !line.is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(3)..].join(" ");
            let first = if answer.ok { "The capture command wrote no screenshot." } else { answer.detail.as_str() };
            let why: Vec<&str> = [first, tail.as_str()].into_iter().filter(|part| !part.is_empty()).collect();
            Err(format!("The screenshot command failed on {} in {}: {}", target.runtime_name, target.where_, why.join(" ")))
        }
    }
}

/// `forgeBranchTip`: the commit `branch` points at on the remote, read with the forge's credential.
async fn forge_branch_tip(host: &crate::plugin_host::PluginHost, remote_url: &str, branch: &str) -> Result<Option<String>, String> {
    let mut env: Vec<(String, String)> = host.forge_git_env(remote_url).await.into_iter().collect();
    env.push(("GIT_TERMINAL_PROMPT".into(), "0".into()));
    let out = crate::domain::repo_manager::git_with(&["ls-remote", "--heads", remote_url, &format!("refs/heads/{branch}")], &env, 60_000).await?;
    Ok(js::trim(&out).split_whitespace().next().filter(|sha| !sha.is_empty()).map(str::to_string))
}

/// `baseCaptureWorkspaceId`: one checkout per repository, kept between captures so builds stay warm.
fn base_capture_workspace_id(repo_id: &str) -> String {
    format!("capture_{repo_id}")
}

/// `createBaseCheckoutScreenshotCapture`: a checkout of the base branch an online computer prepares at the tip the forge reports now.
async fn base_checkout_capture(hub: &WorkerHub, repo_id: &str, remote_url: &str, base_branch: &str, command: &str, url: &str) -> Result<Vec<u8>, String> {
    let context = hub.run_context();
    if let Some(error) = provisioning::provisioner_refusal() {
        return Err(error);
    }
    let tip = forge_branch_tip(&context.plugin_host, remote_url, base_branch).await.map_err(|err| format!("Could not read {base_branch} on {remote_url}: {err}"))?;
    let Some(tip) = tip else { return Err(format!("{remote_url} has no {base_branch} branch yet, so there is no product to screenshot.")) };
    let workstream_id = base_capture_workspace_id(repo_id);
    let online = hub.verify_runtimes().await.map_err(|err| err.to_string())?;
    let request = provisioning::CheckoutRequest {
        workstream_id: workstream_id.clone(),
        branch: base_branch.to_string(),
        base_branch: base_branch.to_string(),
        mode: Some("forge"),
        repo: Some((repo_id.to_string(), Some(remote_url.to_string()))),
        recorded_head: Some(tip.clone()),
        mirror_base_ref: None,
        last_runtime_id: None,
        unpushed: None,
        names: Vec::new(),
        shared_path: String::new(),
    };
    let planned = match provisioning::plan(hub.db(), &context.plugin_host, &request, &online, WORKSPACE_EXEC_TIMEOUT_MS).await.map_err(|err| err.to_string())? {
        provisioning::CheckoutPlan::Ready(planned) => planned,
        provisioning::CheckoutPlan::Refused { detail, .. } => return Err(format!("The screenshot command could not run: {detail}")),
    };
    let where_ = format!("a checkout of {base_branch} it prepared at {}", short_commit(&tip));
    let target = CaptureTarget {
        runtime_id: &planned.runtime_id,
        runtime_name: &planned.runtime_name,
        workstream_id: &workstream_id,
        where_: &where_,
        path: None,
        checkout: planned.checkout.clone(),
    };
    let captured = capture_on_runtime(hub, &target, command, url).await;
    if let Some(lease) = &planned.lease_id {
        provisioning::end_lease(hub.db(), lease).await.map_err(|err| err.to_string())?;
    }
    captured
}

/// `createChromeScreenshotCapture`'s capture: one short-lived headless Chrome per screen, driven over its debugging protocol.
async fn chrome_screenshot(chrome: &str, url: &str, clicks: &[String]) -> anyhow::Result<Vec<u8>> {
    let mut seed = [0u8; 2];
    getrandom::getrandom(&mut seed)?;
    let port = 9400 + u16::from_le_bytes(seed) % 400;
    let profile = ScratchDir::new("autopilot-chrome-")?;
    let mut child = tokio::process::Command::new(chrome)
        .args([
            "--headless=new",
            "--no-sandbox",
            "--disable-gpu",
            "--disable-crash-reporter",
            "--disable-dev-shm-usage",
            "--hide-scrollbars",
            "--no-first-run",
            "--no-default-browser-check",
            "--use-mock-keychain",
            "--password-store=basic",
            "--disable-sync",
            "--disable-background-networking",
        ])
        .arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--user-data-dir={}", profile.path().display()))
        .arg(format!("--window-size={SCREEN_WIDTH},{SCREEN_HEIGHT}"))
        .arg("about:blank")
        .env("HOME", std::env::temp_dir())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let shot = drive_chrome(port, url, clicks).await;
    let _ = child.kill().await;
    shot
}

async fn drive_chrome(port: u16, url: &str, clicks: &[String]) -> anyhow::Result<Vec<u8>> {
    use futures_util::{SinkExt, StreamExt};
    let http = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{port}");
    let mut ready = false;
    for _ in 0..80 {
        if http.get(format!("{base}/json/version")).send().await.is_ok_and(|response| response.status().is_success()) {
            ready = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    anyhow::ensure!(ready, "headless Chrome did not expose its debugging port");
    let target: Value = serde_json::from_str(&http.put(format!("{base}/json/new?{}", crate::auth::encode_uri_component(url))).send().await?.text().await?)?;
    let Some(debugger) = target["webSocketDebuggerUrl"].as_str() else { anyhow::bail!("headless Chrome did not create a page target") };
    let rest = debugger.trim_start_matches("ws://");
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let mut socket = crate::ws::connect(authority, path, &[]).await?;
    let mut next_id = 0u64;
    let mut send = async |method: &str, params: Value| -> anyhow::Result<Value> {
        next_id += 1;
        let id = next_id;
        socket.send(crate::ws::Message::text(json!({ "id": id, "method": method, "params": params }).to_string())).await?;
        while let Some(message) = socket.next().await {
            if let crate::ws::Message::Text(text) = message? {
                let reply: Value = serde_json::from_str(text.as_str()).unwrap_or(Value::Null);
                if reply["id"] == id {
                    return Ok(reply["result"].clone());
                }
            }
        }
        anyhow::bail!("headless Chrome closed its debugging connection")
    };
    send("Page.enable", json!({})).await?;
    send("Emulation.setDeviceMetricsOverride", json!({ "width": SCREEN_WIDTH, "height": SCREEN_HEIGHT, "deviceScaleFactor": 2, "mobile": false })).await?;
    send("Page.navigate", json!({ "url": url })).await?;
    tokio::time::sleep(std::time::Duration::from_millis(1800)).await;
    for click in clicks {
        let expression = format!(
            "(() => {{ const target = [...document.querySelectorAll(\"button, [role=tab], [role=button]\")].find((node) => (node.textContent || \"\").includes({})); if (target) target.click(); return target ? \"clicked\" : \"not-found\"; }})()",
            json!(click)
        );
        send("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true })).await?;
        tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    }
    let screenshot = send("Page.captureScreenshot", json!({ "format": "png", "captureBeyondViewport": false })).await?;
    let Some(data) = screenshot["data"].as_str() else { anyhow::bail!("headless Chrome returned no screenshot data") };
    Ok(base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data.as_bytes())?)
}

fn screen_url(runtime_url: &str, route: &str) -> String {
    static ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^https?://"));
    if ABSOLUTE.is_match(route) {
        return route.to_string();
    }
    let base = runtime_url.trim_end_matches('/');
    if route.starts_with('/') {
        format!("{base}{route}")
    } else {
        format!("{base}/{route}")
    }
}

/// `insertGroundingAttachment`: a screenshot stored as an attachment no workstream owns.
async fn insert_grounding_attachment(db: &PgPool, name: &str, bytes: &[u8]) -> sqlx::Result<String> {
    let id = crate::domain::ids::new_id("att");
    sqlx::query("insert into attachments (id, workstream_id, task_id, run_id, name, mime_type, size, data) values ($1,null,null,null,$2,'image/png',$3,$4)")
        .bind(&id)
        .bind(js::truncate(name, 200))
        .bind(bytes.len() as i64)
        .bind(base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes))
        .execute(db)
        .await?;
    Ok(id)
}

/// A screen that was not captured, for the pack.
fn uncaptured(screen: &RequestedScreen, reason: &str, alt_route: &str) -> Value {
    let mut entry = json!({
        "id": screen_id(screen), "name": screen.name, "route": screen.route, "url": null, "attachmentId": null,
        "alt": format!("{} at {alt_route}", screen.name), "captured": false, "missingReason": reason,
    });
    if !screen.clicks.is_empty() {
        entry["clicks"] = json!(screen.clicks);
    }
    entry
}

/// `createDesignGroundingCollector(...).collect`: the current product at the
/// primary repository's merged commit. A screenshot is taken only when a
/// named commit exists, so an unversioned capture never masquerades as
/// grounding; every failure becomes a `missing` entry with its reason.
async fn collect(hub: &WorkerHub, project_id: &str, context: &Value) -> anyhow::Result<Value> {
    let db = hub.db();
    let requested = requested_grounding_screens(context);
    let runtime_url = Some(configured_source("AUTOPILOT_WORKBENCH_URL")).filter(|url| !url.is_empty());
    let runtime_commit = crate::domain::app_update::snapshot()["sha"].as_str().map(js::trim).filter(|sha| !sha.is_empty()).map(str::to_string);
    let repo = sqlx::query(
        "select id, name, remote_url, source_path, mirror_path, default_branch from repos where project_id = $1
          order by sort_order asc, created_at asc limit 1",
    )
    .bind(project_id)
    .fetch_optional(db)
    .await?;
    let base = |missing: Vec<Value>| {
        let mut pack = missing_collector_grounding(context);
        pack["requestedScreens"] = requested_json(&requested);
        pack["missing"] = Value::Array(missing);
        pack
    };
    let Some(repo) = repo else {
        let commit = json!({ "kind": "commit", "detail": "This project has no repository, so no merged commit could be named for the current screens." });
        return Ok(base(missing_with_screens(commit, &requested, "could not be captured.")));
    };
    let (mut provenance, repo_path) = match resolve_commit(&repo).await? {
        Ok(resolved) => resolved,
        Err(commit) => return Ok(base(missing_with_screens(commit, &requested, "could not be captured without a named commit."))),
    };
    let short = provenance["shortCommit"].as_str().unwrap_or_default().to_string();
    let commit = provenance["commit"].as_str().unwrap_or_default().to_string();
    let repo_name = provenance["repository"]["name"].as_str().unwrap_or_default().to_string();

    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?.flatten();
    let playbook = crate::domain::project_playbook::project_playbook(&configuration.map(|value| crate::db::stored_json(&value)).unwrap_or(Value::Null));
    let (from_playbook, capture_missing) = match playbook.get("capture") {
        Some(command) => {
            let repo_id: String = repo.try_get("id")?;
            let source: Option<String> = repo.try_get("source_path")?;
            playbook_capture(hub, project_id, &repo_id, source.as_deref(), command).await?
        }
        None => (None, None),
    };
    let capture = from_playbook.or_else(chrome_capture);
    let inventory = collect_inventory(Path::new(&repo_path), &commit, context).await;
    let mut missing = inventory.missing.clone();
    let mut notes = inventory.notes.clone();
    let mut screens: Vec<Value> = Vec::new();

    let needs_url = capture.as_ref().is_none_or(Capture::needs_url);
    if let Some(detail) = capture_missing {
        missing.push(json!({ "kind": "runtime", "detail": detail }));
    }
    if needs_url && runtime_url.is_none() {
        missing.push(json!({ "kind": "runtime", "detail": "No way to screenshot the product is configured, so no screenshots could be captured. Add a screenshot command to the project's playbook (any app, native or web)." }));
    } else if capture.is_none() {
        missing.push(json!({ "kind": "runtime", "detail": "No screenshot backend is available in this environment, so no screenshots could be captured." }));
    }

    match capture.as_ref().filter(|_| runtime_url.is_some() || !needs_url) {
        Some(capture) => {
            for screen in &requested {
                if let Some(detail) = &screen.missing {
                    missing.push(missing_screen(detail.clone(), &screen.route));
                    screens.push(uncaptured(screen, detail, if screen.route.is_empty() { "an unnamed route" } else { &screen.route }));
                    continue;
                }
                let url = runtime_url.as_deref().map_or_else(|| screen.route.clone(), |base| screen_url(base, &screen.route));
                let shot = capture.checked_png(hub, &Shot { url: &url, clicks: &screen.clicks }).await;
                match shot {
                    Ok(bytes) => {
                        let id = insert_grounding_attachment(db, &format!("{}-{short}.png", slug(&screen.name)), &bytes).await?;
                        let mut entry = json!({
                            "id": screen_id(screen), "name": screen.name, "route": screen.route,
                            "url": crate::domain::attachments::attachment_url(&id), "attachmentId": id,
                            "alt": format!("{} at {} from {repo_name} @ {short}", screen.name, screen.route),
                            "captured": true, "missingReason": null,
                        });
                        if !screen.clicks.is_empty() {
                            entry["clicks"] = json!(screen.clicks);
                        }
                        screens.push(entry);
                    }
                    Err(err) => {
                        let detail = format!("Screen \"{}\" ({url}) could not be captured: {err}", screen.name);
                        missing.push(json!({ "kind": "screen", "detail": detail, "route": screen.route }));
                        screens.push(uncaptured(screen, &detail, &screen.route));
                    }
                }
            }
        }
        None => {
            for screen in &requested {
                let detail = match (&screen.missing, &runtime_url) {
                    (Some(detail), _) => detail.clone(),
                    (None, None) => format!("Screen \"{}\" could not be captured because the product URL is not configured.", screen.name),
                    (None, Some(_)) => format!("Screen \"{}\" could not be captured because no screenshot backend is available.", screen.name),
                };
                if screen.missing.is_none() {
                    missing.push(missing_screen(detail.clone(), &screen.route));
                }
                screens.push(uncaptured(screen, &detail, if screen.route.is_empty() { "an unnamed route" } else { &screen.route }));
            }
        }
    }

    if strings(&context["screens"]).is_empty() && requested.iter().all(|screen| screen.route == "/") {
        missing.push(json!({ "kind": "scope", "detail": "No screens in scope were named on the design ticket; only the product entry point was requested. Name the screens or routes this feature touches." }));
    }
    for name in strings(&context["components"]) {
        if !inventory.components.iter().any(|component| normalize_name(component["name"].as_str().unwrap_or_default()) == normalize_name(name)) {
            missing.push(json!({ "kind": "component", "detail": format!("The ticket named component \"{name}\", but it was not found at {short}.") }));
        }
    }
    match &runtime_commit {
        None => missing.push(json!({ "kind": "runtime", "detail": "The running app did not report a commit, so the screenshots could not be verified against the named commit. Check GET /api/version on the running app before trusting them." })),
        Some(running) if *running != commit => {
            let detail = format!(
                "The running app reports {}, but the grounding commit is {short}. The screenshots may not match the named commit; verify the running build before trusting the pack.",
                short_commit(running)
            );
            missing.push(json!({ "kind": "runtime", "detail": detail }));
            notes.push(detail);
        }
        Some(_) => {}
    }
    provenance["runtimeUrl"] = json!(runtime_url);
    provenance["runtimeCommit"] = json!(runtime_commit);
    provenance["commitMatchesRuntime"] = match &runtime_commit {
        Some(running) if !commit.is_empty() => json!(*running == commit),
        _ => Value::Null,
    };
    let captured = screens.iter().filter(|screen| screen["captured"] == true).count();
    let status = if missing.is_empty() && captured == screens.len() && captured > 0 {
        "captured"
    } else if captured > 0 || !inventory.components.is_empty() {
        "partial"
    } else {
        "unavailable"
    };
    Ok(json!({
        "status": status,
        "provenance": provenance,
        "requestedScreens": requested_json(&requested),
        "screens": screens,
        "components": inventory.components,
        "tokens": inventory.tokens,
        "conventions": inventory.conventions,
        "missing": missing,
        "provisional": status != "captured",
        "notes": notes,
    }))
}

/* ------------------------------------------------------------------ */
/* Attaching the pack to an artifact                                   */
/* ------------------------------------------------------------------ */

fn normalize_name(value: &str) -> String {
    value.to_lowercase().chars().filter(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit()).collect()
}

fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

fn reuse_universe(grounding: &Value, context: &Value) -> HashSet<String> {
    let mut values: Vec<String> = Vec::new();
    for component in grounding["components"].as_array().into_iter().flatten() {
        let (name, path) = (component["name"].as_str().unwrap_or_default(), component["path"].as_str().unwrap_or_default());
        values.extend([name.to_string(), path.to_string(), basename(path).to_string()]);
    }
    for token in grounding["tokens"].as_array().into_iter().flatten() {
        let name = token["name"].as_str().unwrap_or_default();
        values.extend([name.to_string(), name.strip_prefix("--").unwrap_or(name).to_string()]);
    }
    values.extend(grounding["conventions"].as_array().into_iter().flatten().map(|convention| convention["name"].as_str().unwrap_or_default().to_string()));
    values.extend(strings(&context["components"]).into_iter().map(str::to_string));
    values.extend(strings(&context["patterns"]).into_iter().map(str::to_string));
    values.iter().map(|value| normalize_name(value)).filter(|value| !value.is_empty()).collect()
}

fn collect_impacts(artifact: &Value) -> Vec<&Value> {
    let mut impacts = Vec::new();
    if artifact["impact"].is_object() {
        impacts.push(&artifact["impact"]);
    }
    for key in ["directions", "options"] {
        impacts.extend(artifact[key].as_array().into_iter().flatten().map(|entry| &entry["impact"]).filter(|impact| impact.is_object()));
    }
    impacts
}

fn quoted(values: &[&str]) -> String {
    values.iter().map(|value| format!("\"{value}\"")).collect::<Vec<_>>().join(", ")
}

fn validate_impacts(artifact: &Value, grounding: &Value, context: &Value) -> Result<(), String> {
    let universe = reuse_universe(grounding, context);
    if artifact["kind"] == "directions" {
        for key in ["directions", "options"] {
            for proposal in artifact[key].as_array().into_iter().flatten() {
                if !proposal["impact"].is_object() {
                    return Err(format!(
                        "The direction \"{}\" does not declare impact.reuse/change/add, so a reviewer cannot tell what it reuses from the current product. Add the impact and, when it adds a pattern, newPatternJustification.",
                        proposal["name"].as_str().unwrap_or_default()
                    ));
                }
            }
        }
    }
    if artifact["kind"] == "spec" && !artifact["impact"].is_object() {
        return Err("The spec does not declare impact.reuse/change/add. Add the impact and, when it adds a pattern, newPatternJustification.".into());
    }
    for impact in collect_impacts(artifact) {
        let unresolved: Vec<&str> = strings(&impact["reuse"]).into_iter().filter(|name| !universe.contains(&normalize_name(name))).collect();
        if !unresolved.is_empty() {
            let place = match grounding["provenance"]["shortCommit"].as_str() {
                Some(short) if grounding["provenance"].is_object() => format!("that is not in the current product at {short}"),
                _ => "no current-product grounding was captured".into(),
            };
            return Err(format!("The proposal claims to reuse {}, but {place}. Remove the claim or ground it first.", quoted(&unresolved)));
        }
        let add = strings(&impact["add"]);
        if !add.is_empty() && js::trim(impact["newPatternJustification"].as_str().unwrap_or_default()).is_empty() {
            return Err(format!("The proposal adds {} without saying why the existing patterns are insufficient. Add impact.newPatternJustification.", quoted(&add)));
        }
    }
    Ok(())
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

fn summarize_grounding(grounding: &Value) -> String {
    let provenance = &grounding["provenance"];
    let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
    let place = if provenance.is_object() {
        format!("{} at {} ({})", text(&provenance["repository"]["name"]), text(&provenance["shortCommit"]), text(&provenance["ref"]))
    } else {
        "no named commit".into()
    };
    let count = |key: &str| grounding[key].as_array().map_or(0, Vec::len);
    let screens = grounding["screens"].as_array().into_iter().flatten().filter(|screen| screen["captured"] == true).count();
    let mut parts = vec![
        format!("Current state from {place}."),
        format!("{}.", plural(screens, "screenshot")),
        format!("{}, {}, {}.", plural(count("components"), "component"), plural(count("tokens"), "token"), plural(count("conventions"), "convention")),
    ];
    if count("missing") > 0 {
        parts.push(format!("{} item(s) could not be captured.", count("missing")));
    }
    if grounding["provisional"] == true {
        parts.push("The proposal is provisional.".into());
    }
    parts.join(" ")
}

fn derive_current_state(artifact: &Value, grounding: &Value, context: &Value) -> Value {
    let impacts = collect_impacts(artifact);
    let gather = |key: &str| unique(impacts.iter().flat_map(|impact| strings(&impact[key])));
    let (reuse, change, add) = (gather("reuse"), gather("change"), gather("add"));
    let justifications = unique(impacts.iter().map(|impact| impact["newPatternJustification"].as_str().map(js::trim).unwrap_or_default()));
    let provisional_pack = grounding["provisional"] == true;
    let new_patterns: Vec<Value> = add
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let why = justifications.get(index).or(justifications.first()).cloned().unwrap_or_else(|| {
                if provisional_pack {
                    "Grounding is provisional, so this addition is not yet justified against the current product. Capture the missing evidence before G2.".into()
                } else {
                    format!("No existing component, token or convention covers \"{name}\", so it is added.")
                }
            });
            json!({ "name": name, "whyExistingInsufficient": why })
        })
        .collect();
    let screenshots: Vec<Value> = grounding["screens"].as_array().into_iter().flatten().filter(|screen| screen["captured"] == true).cloned().collect();
    let missing = grounding["missing"].clone();
    let provisional = provisional_pack || missing.as_array().is_some_and(|missing| !missing.is_empty());
    let default_reuse = || {
        let components = grounding["components"].as_array().into_iter().flatten().take(8).filter_map(|component| component["name"].as_str());
        let tokens = grounding["tokens"].as_array().into_iter().flatten().take(6).filter_map(|token| token["name"].as_str());
        unique(strings(&context["patterns"]).into_iter().chain(components).chain(tokens))
    };
    let default_change = || {
        let screens = strings(&context["screens"]);
        if !screens.is_empty() {
            return unique(screens);
        }
        context["route"].as_str().filter(|route| !route.is_empty()).map(|route| vec![route.to_string()]).unwrap_or_default()
    };
    json!({
        "provenance": grounding["provenance"].clone(),
        "screenshots": screenshots,
        "reuse": if reuse.is_empty() { default_reuse() } else { reuse },
        "change": if change.is_empty() { default_change() } else { change },
        "add": add,
        "newPatterns": new_patterns,
        "missing": missing,
        "provisional": provisional,
        "summary": summarize_grounding(grounding),
    })
}

fn list_or(values: &Value, empty: &str) -> String {
    let values = strings(values);
    if values.is_empty() { empty.to_string() } else { values.join(", ") }
}

fn current_state_markdown(state: &Value) -> String {
    let text = |value: &Value| js::to_string(Some(value)).unwrap_or_else(|| "undefined".into());
    let provenance = &state["provenance"];
    let mut lines: Vec<String> = vec![
        "## Current state (grounding)".into(),
        String::new(),
        if provenance.is_object() {
            let from = provenance["runtimeUrl"].as_str().filter(|url| !url.is_empty()).map(|url| format!(" from {url}")).unwrap_or_default();
            format!(
                "_Captured from **{}** at **{}** (`{}`) on {}{from}._",
                text(&provenance["repository"]["name"]),
                text(&provenance["shortCommit"]),
                text(&provenance["ref"]),
                text(&provenance["capturedAt"])
            )
        } else {
            "_No current-product commit could be named for this pass._".into()
        },
        String::new(),
    ];
    if state["provisional"] == true {
        lines.push("**Provisional.** Some current-state evidence is missing, so this artifact does not present invented UI as grounded.".into());
        lines.push(String::new());
    }
    lines.extend(["### Screenshots".to_string(), String::new()]);
    let screenshots = state["screenshots"].as_array().cloned().unwrap_or_default();
    if screenshots.is_empty() {
        lines.push("- No screenshots were captured.".into());
    } else {
        for screen in &screenshots {
            let url = js::to_string(Some(&screen["url"])).unwrap_or_else(|| "null".into());
            lines.push(format!("- [{} ({})]({url}) — {}", text(&screen["name"]), text(&screen["route"]), text(&screen["alt"])));
        }
    }
    lines.extend([String::new(), "### Reuse / change / add".into(), String::new()]);
    lines.push(format!("- **Reuse:** {}", list_or(&state["reuse"], "none captured")));
    lines.push(format!("- **Change:** {}", list_or(&state["change"], "none named")));
    lines.push(format!("- **Add:** {}", list_or(&state["add"], "nothing new claimed")));
    let patterns = state["newPatterns"].as_array().cloned().unwrap_or_default();
    if !patterns.is_empty() {
        lines.extend([String::new(), "### Why an existing pattern is insufficient".into(), String::new()]);
        lines.extend(patterns.iter().map(|pattern| format!("- **{}:** {}", text(&pattern["name"]), text(&pattern["whyExistingInsufficient"]))));
    }
    let missing = state["missing"].as_array().cloned().unwrap_or_default();
    if !missing.is_empty() {
        lines.extend([String::new(), "### Missing current-product evidence".into(), String::new()]);
        lines.extend(missing.iter().map(|entry| format!("- **{}:** {}", text(&entry["kind"]), text(&entry["detail"]))));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// `attachGroundingToArtifact`: attach the stored pack and the current-state
/// section, refusing claims the current product cannot support. A built-in
/// artifact (`prepend_body`) also carries the section in its markdown.
pub fn attach_grounding_to_artifact(artifact: &Value, grounding: &Value, context: &Value, prepend_body: bool) -> Result<Value, String> {
    validate_impacts(artifact, grounding, context)?;
    if let (Some(cited), Some(short)) = (artifact["currentState"]["provenance"]["commit"].as_str(), grounding["provenance"]["shortCommit"].as_str()) {
        if Some(cited) != grounding["provenance"]["commit"].as_str() {
            return Err(format!(
                "The artifact cites commit {}, but the grounding pack was captured at {short}. Use the attached current-state evidence.",
                js::slice(cited, 0, 7)
            ));
        }
    }
    let current_state = derive_current_state(artifact, grounding, context);
    let mut next = artifact.clone();
    next["grounding"] = grounding.clone();
    next["currentState"] = current_state.clone();
    let mut meta = artifact["meta"].as_object().cloned().unwrap_or_default();
    meta.insert(
        "grounding".into(),
        json!({
            "status": grounding["status"].clone(),
            "provisional": grounding["provisional"].clone(),
            "commit": grounding["provenance"]["commit"].as_str(),
            "shortCommit": grounding["provenance"]["shortCommit"].as_str(),
            "screens": grounding["screens"].as_array().into_iter().flatten().filter(|screen| screen["captured"] == true).count(),
            "missing": grounding["missing"].as_array().map_or(0, Vec::len),
        }),
    );
    next["meta"] = Value::Object(meta);
    let body = artifact["body"].as_str().unwrap_or_default();
    if prepend_body && artifact["format"] == "markdown" && !body.contains("## Current state (grounding)") {
        next["body"] = json!(format!("{}\n{body}", current_state_markdown(&current_state)));
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grounding_finds_components_and_tokens_in_the_tree_when_nothing_is_configured() {
        let tree: Vec<String> = [
            "apps/native/ui/src/lib.rs",
            "apps/native/ui/src/button.rs",
            "apps/native/ui/src/theme.rs",
            "apps/native/shared/src/theme.tokens.css",
            "web/src/components/Card.tsx",
            "web/src/components/Card.test.tsx",
            "README.md",
        ]
        .map(str::to_string)
        .into();
        assert_eq!(discover_component_files(&tree), ["apps/native/ui/src/button.rs", "web/src/components/Card.tsx"]);
        assert_eq!(discover_token_source(&tree), "apps/native/shared/src/theme.tokens.css");
        assert_eq!(discover_token_source(&["README.md".to_string()]), "");
        assert_eq!(component_name_from_path("web/src/components/Card.TSX"), "Card");
    }

    #[test]
    fn tokens_are_read_from_the_root_block_once_each() {
        let css = "body { --ignored: 1px; }\n:root {\n  --accent: #3366ff;\n  --accent: red;\n  --space-2 : 8px ;\n}";
        assert_eq!(
            inventory_tokens(css, "src/tokens.css"),
            vec![json!({ "name": "--accent", "value": "#3366ff", "source": "src/tokens.css" }), json!({ "name": "--space-2", "value": "8px", "source": "src/tokens.css" })]
        );
        let conventions: Vec<&str> = CONVENTION_SIGNALS.iter().filter(|(_, test)| test("<b className=\"tag x\"/> <i className={`hint`}/>").is_some()).map(|(name, _)| *name).collect();
        assert_eq!(conventions, ["Secondary copy uses .hint", "Badges use .tag and .pill"]);
    }
}
