//! A design review's current-product grounding pack: as a design turn's
//! lease reads it, and as the stage engine ensures one and attaches it to an
//! artifact. Port of `normalizeDesignGrounding`, `deliverDesignGrounding`,
//! `ensureDesignGrounding`, `unavailableDesignGrounding`,
//! `requestedGroundingScreens` and `attachGroundingToArtifact` in
//! `apps/api/src/domain/design-grounding.ts`. Collecting a pack (the
//! repository inventory and the screenshots taken through the worker hub)
//! stays there: [`ensure_design_grounding`] asks the TypeScript API for it
//! over the hub's link (`design.grounding`).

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
use crate::domain::worker_hub::WorkerHub;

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
    missing: Option<String>,
}

/// An optional trailing click recipe: `name -> /route [Design > Open]`.
fn split_click_recipe(value: &str) -> (String, String) {
    static RECIPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\s*$").expect("pattern"));
    match RECIPE.captures(value) {
        Some(found) => (js::trim(&value[..found.get(0).map_or(0, |all| all.start())]).to_string(), found[1].to_string()),
        None => (value.to_string(), String::new()),
    }
}

fn clicks_key(recipe: &str) -> String {
    recipe.split('>').map(js::trim).filter(|step| !step.is_empty()).collect::<Vec<_>>().join(">").to_lowercase()
}

/// `requestedGroundingScreens`: a route is capturable; a named state without one is a missing entry.
fn requested_grounding_screens(context: &Value) -> Vec<RequestedScreen> {
    static ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(https?://|/)").expect("pattern"));
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?)\s*(?:->|:|\|)\s*(/.*|https?://.*)$").expect("pattern"));
    let mut out: Vec<RequestedScreen> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |name: String, route: String, recipe: &str, missing: Option<String>| {
        if seen.insert(format!("{}|{route}|{}", name.to_lowercase(), clicks_key(recipe))) {
            out.push(RequestedScreen { name, route, missing });
        }
    };
    for entry in strings(&context["screens"]) {
        let value = js::trim(entry);
        if value.is_empty() {
            continue;
        }
        if ABSOLUTE.is_match(value) {
            let (route, recipe) = split_click_recipe(value);
            add(route.clone(), route, &recipe, None);
            continue;
        }
        if let Some(split) = SPLIT.captures(value) {
            let (route, recipe) = split_click_recipe(js::trim(&split[2]));
            let name = js::trim(&split[1]);
            add(if name.is_empty() { route.clone() } else { name.to_string() }, route, &recipe, None);
            continue;
        }
        let detail = format!("Screen \"{value}\" has no route or URL, so it could not be captured. Name a route for it (for example \"{value} -> /settings\").");
        add(value.to_string(), String::new(), "", Some(detail));
    }
    let route = js::trim(context["route"].as_str().unwrap_or_default());
    if !route.is_empty() {
        let (route, recipe) = split_click_recipe(route);
        add("Current route".into(), route, &recipe, None);
    }
    if out.is_empty() {
        out.push(RequestedScreen { name: "Product entry point".into(), route: "/".into(), missing: None });
    }
    out
}

/// `missingCollectorGrounding`: the pack when no collector ran.
fn missing_collector_grounding(context: &Value) -> Value {
    let requested = requested_grounding_screens(context);
    let mut missing = vec![json!({ "kind": "commit", "detail": "No current-product grounding was captured: the design pass did not have a repository commit to name." })];
    for screen in &requested {
        let mut entry = json!({ "kind": "screen", "detail": screen.missing.clone().unwrap_or_else(|| format!("Screen \"{}\" could not be captured.", screen.name)) });
        if !screen.route.is_empty() {
            entry["route"] = json!(screen.route);
        }
        missing.push(entry);
    }
    missing.push(json!({ "kind": "component", "detail": "No component, token or convention inventory was captured." }));
    json!({
        "status": "unavailable",
        "provenance": null,
        "requestedScreens": requested.iter().map(|screen| json!({ "name": screen.name, "route": screen.route })).collect::<Vec<_>>(),
        "screens": requested.iter().map(|screen| json!({
            "id": format!("screen-{}-{}", slug(&screen.name), slug(if screen.route.is_empty() { "no-route" } else { &screen.route })),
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

/// `ensureDesignGrounding`: the review's stored pack, else a new one stored
/// on the review. With `collector` (the TypeScript API's, asked over the
/// hub's link) a pack that captured nothing is collected again; without one
/// a missing pack is the deterministic one naming what is missing.
pub async fn ensure_design_grounding(db: &PgPool, review_id: &str, collector: Option<&WorkerHub>) -> anyhow::Result<Option<Value>> {
    let Some(row) = sqlx::query("select grounding, context from design_reviews where id = $1").bind(review_id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let stored: Option<Value> = row.try_get("grounding")?;
    let existing = stored.as_ref().and_then(normalize_design_grounding);
    if let Some(existing) = existing.filter(|existing| !(collector.is_some() && existing["status"] == "unavailable")) {
        return Ok(Some(existing));
    }
    if let Some(hub) = collector {
        let collected = hub.call_typescript("design.grounding", json!({ "reviewId": review_id })).await?;
        return Ok((!collected.is_null()).then_some(collected));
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
    let grounding = missing_collector_grounding(&normalized);
    sqlx::query("update design_reviews set grounding = $2::jsonb where id = $1").bind(review_id).bind(&grounding).execute(db).await?;
    Ok(Some(grounding))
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
