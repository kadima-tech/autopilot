//! Design reviews: what a project can run for one, the read model and the
//! writes that need no run. Port of `loadDesignCapabilities`,
//! `loadDesignReviewView`, `listDesignReviewSummaries`, `setDesignCount` and
//! `decideDesignDirection` in `apps/plugin-host/src/domain/design-review.ts`. The
//! TypeScript API keeps its read model for the commands that start runs.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use autopilot_contracts::commands::{DesignCountSet, DesignDirectionDecide};
use autopilot_contracts::design_review::{
    design_mode_definitions, design_questions_text, design_skill_pack, design_skill_packs, normalize_design_count,
    DesignArtifact, DesignArtifactFormat, DesignBuiltinOffering, DesignCapabilityView, DesignConversationEntry,
    DesignConversationKind, DesignConversationRole, DesignDirectionDecision, DesignDirectionSelectionView,
    DesignExecutionStatus, DesignExecutionView, DesignGate, DesignGateDecision, DesignGateDecisionView, DesignGrounding,
    DesignHarnessCapability, DesignHarnessNeed, DesignIntent, DesignModeOffering, DesignOutputMode,
    DesignPackModeOffering, DesignPackOffering, DesignPrototypeFormat, DesignPrototypeLink, DesignPrototypeState,
    DesignPrototypeView, DesignQuestion, DesignReviewStatus, DesignReviewSummary, DesignReviewView, DesignSessionStage,
    DesignSessionView, DesignStage, DesignVersionStatus, DesignVersionView, DESIGN_DEFAULT_COUNT,
};
use autopilot_contracts::harness::HarnessStatus;
use autopilot_contracts::harnesses::{harness_catalog, harness_definitions};
use autopilot_contracts::js;
use autopilot_contracts::views::{project_allows_harness, project_harness_policy};
use indexmap::IndexMap;
use regex::Regex;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::{node_row, stored_json};
use crate::domain::design_tickets::ensure_legacy_design_reviews_migrated;
use crate::domain::ids::new_id;
use crate::domain::model_selection::{catalog_for_adapter, catalogs_from_runtimes};
use crate::domain::routing::project_configuration;
use crate::domain::runtime_capabilities::offered_capabilities;

const IMAGE_UNAVAILABLE: &str = "No configured harness can generate images. The detected harnesses emit text and files only; choose the annotated low-fi spec or the interactive HTML prototype instead.";

/// What an adapter can produce for design, as its harness declares.
fn design_capability(adapter: &str) -> (Vec<DesignOutputMode>, Vec<DesignHarnessNeed>) {
    harness_definitions()
        .iter()
        .find(|definition| definition.spec.adapter.as_deref() == Some(adapter))
        .and_then(|definition| definition.design.clone())
        .map_or_else(Default::default, |design| (design.modes, design.needs))
}

fn mode_names(modes: &[DesignOutputMode]) -> String {
    modes.iter().map(|mode| mode.label()).collect::<Vec<_>>().join(" / ")
}

fn satisfies(have: &[DesignHarnessNeed], required: &[DesignHarnessNeed]) -> bool {
    required.iter().all(|need| have.contains(need))
}

fn names(harnesses: &[DesignHarnessCapability]) -> String {
    harnesses.iter().map(|harness| harness.name.as_str()).collect::<Vec<_>>().join(", ")
}

struct Reported {
    status: HarnessStatus,
    detail: String,
}

/// The project's capabilities, or `None` when there is no such project.
pub async fn load_design_capabilities(db: &PgPool, project_id: &str) -> anyhow::Result<Option<DesignCapabilityView>> {
    crate::plugins::refresh_harness_registry(db).await?;
    let Some(configuration) = project_configuration(db, project_id).await? else { return Ok(None) };
    let policy = project_harness_policy(&configuration);
    let capabilities: Vec<Value> = sqlx::query("select capabilities from runtimes where status = 'online'")
        .fetch_all(db)
        .await?
        .iter()
        .map(|row| row.get::<Option<Value>, _>("capabilities").unwrap_or(Value::Null))
        .collect();

    let mut ready: HashSet<String> = HashSet::new();
    let mut reported: HashMap<String, Reported> = HashMap::new();
    for raw in &capabilities {
        let caps = offered_capabilities(raw);
        if let Some(Value::Array(adapters)) = caps.get("adapters") {
            for adapter in adapters {
                let value = js::trim(&js::to_string(Some(adapter)).unwrap_or_default()).to_string();
                if !value.is_empty() && value != "scripted" {
                    ready.insert(value);
                }
            }
        }
        if let Some(Value::Array(harnesses)) = caps.get("harnesses") {
            for harness in harnesses {
                let id = js::trim(&js::to_string(harness.get("id")).unwrap_or_default()).to_string();
                let adapter = match harness.get("adapter").filter(|value| !value.is_null()) {
                    Some(value) => js::trim(&js::to_string(Some(value)).unwrap_or_default()).to_string(),
                    None => id,
                };
                if adapter.is_empty() {
                    continue;
                }
                let status = match js::to_string(harness.get("status")).as_deref() {
                    Some("ready") => HarnessStatus::Ready,
                    Some("broken") => HarnessStatus::Broken,
                    _ => HarnessStatus::Missing,
                };
                reported.insert(adapter, Reported { status, detail: js::to_string(harness.get("detail")).unwrap_or_default() });
            }
        }
    }
    let catalogs = catalogs_from_runtimes(&capabilities);

    let harnesses: Vec<DesignHarnessCapability> = harness_catalog()
        .into_iter()
        .filter_map(|spec| {
            let adapter = spec.adapter.filter(|adapter| !adapter.is_empty())?;
            let is_ready = ready.contains(&adapter);
            let report = reported.get(&adapter);
            let allowed = project_allows_harness(&policy, &adapter);
            let (modes, needs) = if is_ready { design_capability(&adapter) } else { Default::default() };
            let status = if is_ready {
                HarnessStatus::Ready
            } else if report.is_some_and(|report| report.status == HarnessStatus::Broken) {
                HarnessStatus::Broken
            } else {
                HarnessStatus::Missing
            };
            let reason = if !is_ready && status == HarnessStatus::Broken {
                let detail = report.map(|report| report.detail.as_str()).filter(|detail| !detail.is_empty());
                format!("Detected but unusable{}.", detail.map(|detail| format!(": {detail}")).unwrap_or_default())
            } else if !is_ready && report.is_some_and(|report| report.status == HarnessStatus::Ready) {
                "Detected on a runtime, but no adapter drives it yet.".to_string()
            } else if !is_ready {
                "Not installed on any online computer. Install it from Settings → Computers.".to_string()
            } else if !allowed {
                "Ready, but not assigned to this project. Assign it in the project's Harnesses tab.".to_string()
            } else if modes.is_empty() {
                "Ready, but no design output support is declared for this harness.".to_string()
            } else {
                format!("Ready; can produce {}.", mode_names(&modes))
            };
            Some(DesignHarnessCapability {
                models: Some(catalog_for_adapter(&catalogs, &adapter)),
                adapter,
                name: spec.name,
                status,
                allowed,
                modes,
                needs,
                reason,
            })
        })
        .collect();
    let none_ready = harnesses.iter().all(|harness| harness.status != HarnessStatus::Ready);

    let modes: Vec<DesignModeOffering> = design_mode_definitions()
        .iter()
        .map(|definition| {
            let qualified: Vec<DesignHarnessCapability> = harnesses
                .iter()
                .filter(|harness| {
                    harness.allowed
                        && harness.status == HarnessStatus::Ready
                        && harness.modes.contains(&definition.id)
                        && satisfies(&harness.needs, &definition.needs)
                })
                .cloned()
                .collect();
            let reason = if !qualified.is_empty() {
                let plural = if qualified.len() == 1 { "" } else { "es" };
                format!("{} qualified harness{plural}: {}.", qualified.len(), names(&qualified))
            } else if definition.id == DesignOutputMode::GeneratedImage {
                IMAGE_UNAVAILABLE.to_string()
            } else if none_ready {
                "No online computer has a harness installed. Install one from Settings → Computers before starting a review.".to_string()
            } else if harnesses.iter().all(|harness| !harness.allowed || harness.status != HarnessStatus::Ready) {
                "No ready harness is assigned to this project. Assign one in the project's Harnesses tab.".to_string()
            } else {
                let needs: Vec<&str> = definition.needs.iter().map(|need| need.as_str()).collect();
                format!("No ready harness declares the capabilities this mode needs ({}).", needs.join(", "))
            };
            DesignModeOffering {
                id: definition.id,
                label: definition.label.clone(),
                description: definition.description.clone(),
                available: !qualified.is_empty(),
                reason,
                qualified_harnesses: qualified,
            }
        })
        .collect();

    let offering = |id: DesignOutputMode| modes.iter().find(|mode| mode.id == id);
    let packs: Vec<DesignPackOffering> = design_skill_packs()
        .iter()
        .map(|pack| {
            let available_modes: Vec<DesignPackModeOffering> = pack
                .modes
                .iter()
                .map(|mode| DesignPackModeOffering {
                    id: *mode,
                    available: offering(*mode).is_some_and(|offering| offering.available),
                    reason: offering(*mode).map_or_else(|| "This mode is not offered.".to_string(), |offering| offering.reason.clone()),
                })
                .collect();
            let mut qualified: Vec<DesignHarnessCapability> = Vec::new();
            for harness in pack.modes.iter().filter_map(|mode| offering(*mode)).flat_map(|offering| &offering.qualified_harnesses) {
                if !satisfies(&harness.needs, &pack.needs) {
                    continue;
                }
                match qualified.iter_mut().find(|seen| seen.adapter == harness.adapter) {
                    Some(seen) => *seen = harness.clone(),
                    None => qualified.push(harness.clone()),
                }
            }
            let usable: Vec<DesignOutputMode> = available_modes.iter().filter(|mode| mode.available).map(|mode| mode.id).collect();
            let available = !qualified.is_empty() && !usable.is_empty();
            let reason = if available {
                format!("Qualified on {} for {}.", names(&qualified), mode_names(&usable))
            } else if pack.modes == [DesignOutputMode::GeneratedImage] {
                IMAGE_UNAVAILABLE.to_string()
            } else if none_ready {
                "No online computer has a harness installed.".to_string()
            } else {
                format!("No configured harness can produce this pack's modes ({}).", mode_names(&pack.modes))
            };
            DesignPackOffering {
                id: pack.id.clone(),
                name: pack.name.clone(),
                summary: pack.summary.clone(),
                source: pack.source,
                registered: true,
                available,
                reason,
                stages: pack.stages.clone(),
                modes: pack.modes.clone(),
                needs: pack.needs.clone(),
                reference: pack.reference.clone(),
                available_modes,
                qualified_harnesses: qualified,
            }
        })
        .collect();

    let builtin_available = modes.iter().any(|mode| mode.available);
    let builtin = DesignBuiltinOffering {
        label: "Built-in stage prompts".to_string(),
        available: builtin_available,
        reason: if builtin_available {
            "Uses the platform's fixed stage prompts for all five stages.".to_string()
        } else {
            "No output mode is currently available, so the built-in prompts cannot run.".to_string()
        },
        available_modes: modes
            .iter()
            .map(|mode| DesignPackModeOffering { id: mode.id, available: mode.available, reason: mode.reason.clone() })
            .collect(),
    };
    Ok(Some(DesignCapabilityView { modes, packs, harnesses, builtin, generated_at: js::now_iso() }))
}

/* ------------------------------------------------------------------ */
/* Read model                                                          */
/* ------------------------------------------------------------------ */

type DbRow = Map<String, Value>;

/// `String(row[key] ?? "")`.
fn text(row: &DbRow, key: &str) -> String {
    js::to_string(row.get(key)).unwrap_or_default()
}

/// `row[key] == null ? null : String(row[key])`.
fn nullable(row: &DbRow, key: &str) -> Option<String> {
    js::to_string(row.get(key))
}

/// A stored string read as the union the TypeScript view casts it to.
fn cast<T: DeserializeOwned>(value: &str) -> anyhow::Result<T> {
    serde_json::from_value(Value::String(value.to_string())).map_err(|err| anyhow::anyhow!("{value:?}: {err}"))
}

/// `parseJson`: JSON text is parsed, `null` is `{}`.
fn parse_json(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_else(|_| json!({})),
        Some(other) => other.clone(),
    }
}

fn normalize_design_intent(value: Option<&Value>) -> DesignIntent {
    if value.and_then(Value::as_str) == Some("iteration") { DesignIntent::Iteration } else { DesignIntent::NewFeature }
}

/// `normalizeDesignGrounding` in `design-grounding.ts`: an empty or invalid pack is none.
fn normalize_design_grounding(value: Option<&Value>) -> Option<DesignGrounding> {
    let raw = parse_json(value);
    match &raw {
        Value::Object(map) if map.is_empty() => None,
        Value::Array(items) if items.is_empty() => None,
        Value::Object(_) | Value::Array(_) => autopilot_contracts::parse_opt(&raw),
        _ => None,
    }
}

fn map_version(row: &DbRow) -> anyhow::Result<DesignVersionView> {
    Ok(DesignVersionView {
        id: text(row, "id"),
        review_id: text(row, "review_id"),
        stage: cast(&text(row, "stage"))?,
        version: row.get("version").and_then(Value::as_i64).unwrap_or(1),
        artifact: serde_json::from_value::<DesignArtifact>(parse_json(row.get("artifact")))?,
        mode: cast(&text(row, "mode"))?,
        pack_id: nullable(row, "pack_id"),
        harness: text(row, "harness"),
        harness_reason: text(row, "harness_reason"),
        generator: nullable(row, "generator").unwrap_or_else(|| "builtin-v1".into()),
        prompt: text(row, "prompt"),
        notes: text(row, "notes"),
        status: if row.get("status").and_then(Value::as_str) == Some("approved") { DesignVersionStatus::Approved } else { DesignVersionStatus::Draft },
        approved_at: nullable(row, "approved_at"),
        approved_by: nullable(row, "approved_by"),
        created_at: nullable(row, "created_at").unwrap_or_else(js::now_iso),
    })
}

fn map_gate(row: &DbRow) -> anyhow::Result<DesignGateDecisionView> {
    Ok(DesignGateDecisionView {
        id: text(row, "id"),
        review_id: text(row, "review_id"),
        gate: cast(&text(row, "gate"))?,
        version_id: text(row, "version_id"),
        decision: if row.get("decision").and_then(Value::as_str) == Some("approved") { DesignGateDecision::Approved } else { DesignGateDecision::Rejected },
        direction_id: nullable(row, "direction_id"),
        note: text(row, "note"),
        actor_id: nullable(row, "actor_id").unwrap_or_else(|| "local-user".into()),
        created_at: nullable(row, "created_at").unwrap_or_else(js::now_iso),
    })
}

/// The first of the newest versions of a stage, as a stable sort leaves it.
fn latest_version(versions: &[DesignVersionView], stage: DesignStage) -> Option<&DesignVersionView> {
    let mut matching: Vec<&DesignVersionView> = versions.iter().filter(|version| version.stage == stage).collect();
    matching.sort_by_key(|version| std::cmp::Reverse(version.version));
    matching.first().copied()
}

fn approved_gate(gates: &[DesignGateDecisionView], gate: DesignGate) -> Option<&DesignGateDecisionView> {
    let mut approved: Vec<&DesignGateDecisionView> =
        gates.iter().filter(|decision| decision.gate == gate && decision.decision == DesignGateDecision::Approved).collect();
    approved.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    approved.first().copied()
}

fn gate_stage(gate: DesignGate) -> Option<DesignStage> {
    DesignStage::ALL.iter().copied().find(|stage| stage.gate() == Some(gate))
}

fn direction_name(version: Option<&DesignVersionView>, id: &str) -> Option<String> {
    version?.artifact.directions.as_ref()?.iter().find(|direction| direction.id == id).map(|direction| direction.name.clone())
}

fn map_direction_selection(row: &DbRow, versions: &[DesignVersionView]) -> Option<DesignDirectionSelectionView> {
    let version = versions.iter().find(|entry| entry.id == text(row, "version_id"))?;
    let direction_id = text(row, "direction_id");
    Some(DesignDirectionSelectionView {
        direction_name: direction_name(Some(version), &direction_id).unwrap_or_else(|| direction_id.clone()),
        direction_id,
        decision: if row.get("decision").and_then(Value::as_str) == Some("discard") { DesignDirectionDecision::Discard } else { DesignDirectionDecision::Keep },
        note: text(row, "note"),
        version_id: version.id.clone(),
        version: version.version,
        decided_at: nullable(row, "created_at").unwrap_or_else(js::now_iso),
    })
}

/// JavaScript's `\s`, which Rust's Unicode `\s` differs from on U+0085 and U+FEFF.
const JS_SPACE: &str = r"[\t\x0B\x0C \xA0\x{FEFF}\n\r\x{2028}\x{2029}\x{1680}\x{2000}-\x{200A}\x{202F}\x{205F}\x{3000}]";

/// Whether an HTML artifact has a real control to click; a static mock is a proposal, not a prototype.
fn html_is_interactive(html: &str) -> bool {
    static INTERACTIVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"<{JS_SPACE}*(?i-u:(?:a|button|input|select|textarea|form|details|summary)\b)|(?i-u:\bon[a-z]+){JS_SPACE}*=|<{JS_SPACE}*(?i-u:script\b)"
        ))
        .unwrap()
    });
    INTERACTIVE.is_match(html)
}

fn empty_prototype(state: DesignPrototypeState, reason: Option<String>) -> DesignPrototypeView {
    DesignPrototypeView {
        state,
        label: "Prototype".into(),
        version_id: None,
        version: None,
        title: None,
        format: None,
        clickable: false,
        direction_id: None,
        direction_name: None,
        source_version_id: None,
        source_version: None,
        iteration: None,
        reason,
    }
}

/// The prototype the review surface may show: the pinned spec after handoff,
/// else the latest, and never a static or unlinked artifact as clickable.
fn prototype_for(row: &DbRow, versions: &[DesignVersionView], mode: DesignOutputMode) -> DesignPrototypeView {
    if mode != DesignOutputMode::HtmlPrototype {
        return empty_prototype(
            DesignPrototypeState::Unavailable,
            Some(format!(
                "This review uses {}. A clickable prototype is only produced in the interactive HTML prototype design mode; start a new design in that mode.",
                mode.label()
            )),
        );
    }
    let pinned = nullable(row, "pinned_spec_version_id").and_then(|id| versions.iter().find(|version| version.id == id));
    let Some(spec) = pinned.or_else(|| latest_version(versions, DesignStage::Spec)) else {
        if text(row, "status") == "blocked" && js::truthy(row.get("last_error")) {
            return empty_prototype(DesignPrototypeState::Unavailable, nullable(row, "last_error"));
        }
        return empty_prototype(
            DesignPrototypeState::None,
            Some("No prototype yet. Keep a direction and build one; only an interactive HTML artifact is marked clickable.".into()),
        );
    };
    let artifact = &spec.artifact;
    let base = DesignPrototypeView {
        version_id: Some(spec.id.clone()),
        version: Some(spec.version),
        title: Some(artifact.title.clone()),
        format: Some(if artifact.format == DesignArtifactFormat::Html { DesignPrototypeFormat::Html } else { DesignPrototypeFormat::Markdown }),
        ..empty_prototype(DesignPrototypeState::Unavailable, None)
    };
    let refuse = |state: DesignPrototypeState, reason: &str| DesignPrototypeView { state, reason: Some(reason.into()), ..base.clone() };
    if artifact.format != DesignArtifactFormat::Html {
        return refuse(
            DesignPrototypeState::Unavailable,
            "The current spec is a static document, not a clickable prototype. No static proposal is presented as interactive.",
        );
    }
    if js::trim(&artifact.body).is_empty() {
        return refuse(DesignPrototypeState::Broken, "The prototype artifact has no HTML content.");
    }
    let chosen_id = text(row, "chosen_direction_version_id");
    let chosen_version = versions.iter().find(|version| version.id == chosen_id);
    let direction_id = artifact
        .prototype
        .as_ref()
        .map(|link| link.direction_id.clone())
        .or_else(|| artifact.meta.as_ref().and_then(|meta| meta.get("directionId")).and_then(Value::as_str).map(str::to_string))
        .or_else(|| nullable(row, "chosen_direction_id"));
    let source_version = match &artifact.prototype {
        Some(link) => versions.iter().find(|version| version.id == link.source_version_id),
        None => match chosen_version {
            Some(chosen) if chosen.stage == DesignStage::Directions => Some(chosen),
            _ => latest_version(versions, DesignStage::Directions),
        },
    };
    let direction = direction_id.as_deref().and_then(|id| direction_name(source_version, id));
    let (Some(direction_id), Some(source_version), Some(direction_name)) =
        (direction_id.filter(|id| !id.is_empty()), source_version, direction)
    else {
        return refuse(
            DesignPrototypeState::Broken,
            "The prototype is not linked to a source direction that exists in this review, so its link cannot be shown as working.",
        );
    };
    let link = artifact.prototype.clone().unwrap_or(DesignPrototypeLink {
        prototype: true,
        label: "Prototype".into(),
        direction_id,
        direction_name,
        source_version_id: source_version.id.clone(),
        source_version: source_version.version,
        iteration: source_version.version,
    });
    let interactive = html_is_interactive(&artifact.body);
    DesignPrototypeView {
        state: if interactive { DesignPrototypeState::Available } else { DesignPrototypeState::Unavailable },
        clickable: interactive,
        direction_id: Some(link.direction_id),
        direction_name: Some(link.direction_name),
        source_version_id: Some(link.source_version_id),
        source_version: Some(link.source_version),
        iteration: Some(link.iteration),
        reason: (!interactive).then(|| "The HTML artifact has no clickable controls. It is a static proposal, not an interactive prototype.".into()),
        ..base
    }
}

fn build_session(
    row: &DbRow,
    versions: &[DesignVersionView],
    gates: &[DesignGateDecisionView],
    selection_rows: &[DbRow],
    mode: DesignOutputMode,
) -> DesignSessionView {
    let directions = latest_version(versions, DesignStage::Directions);
    let mut selections: Vec<DesignDirectionSelectionView> = match directions {
        Some(directions) => selection_rows
            .iter()
            .filter(|selection| text(selection, "version_id") == directions.id)
            .filter_map(|selection| map_direction_selection(selection, versions))
            .collect(),
        None => Vec::new(),
    };
    selections.sort_by(|a, b| a.decided_at.cmp(&b.decided_at));
    let g2 = approved_gate(gates, DesignGate::G2);
    let mut carried: Vec<DesignDirectionSelectionView> =
        selections.iter().filter(|selection| selection.decision == DesignDirectionDecision::Keep).cloned().collect();
    if let Some((g2, chosen)) = g2.and_then(|g2| g2.direction_id.as_deref().filter(|id| !id.is_empty()).map(|id| (g2, id))) {
        if !carried.iter().any(|selection| selection.direction_id == chosen) {
            carried.push(DesignDirectionSelectionView {
                direction_id: chosen.to_string(),
                direction_name: direction_name(directions, chosen).unwrap_or_else(|| chosen.to_string()),
                decision: DesignDirectionDecision::Keep,
                note: "Chosen at G2.".into(),
                version_id: directions.map_or_else(|| g2.version_id.clone(), |directions| directions.id.clone()),
                version: directions.map_or(0, |directions| directions.version),
                decided_at: g2.created_at.clone(),
            });
        }
    }
    let produced_count = directions.map_or(0, |directions| {
        let artifact = &directions.artifact;
        artifact.options.as_ref().map(Vec::len).or_else(|| artifact.directions.as_ref().map(Vec::len)).unwrap_or(0) as i64
    });
    DesignSessionView {
        stage: match (directions, g2) {
            (None, _) => DesignSessionStage::Explore,
            (Some(_), Some(_)) => DesignSessionStage::Prototype,
            (Some(_), None) => DesignSessionStage::Select,
        },
        requested_count: normalize_design_count(row.get("design_count").unwrap_or(&Value::Null), DESIGN_DEFAULT_COUNT),
        produced_count,
        iteration: directions.map_or(0, |directions| directions.version),
        selections,
        carried_forward: carried,
        prototype: prototype_for(row, versions, mode),
    }
}

fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// Whether a multiline `^` holds before `chars[at]`.
fn at_line_start(chars: &[char], at: usize) -> bool {
    at == 0 || is_line_terminator(chars[at - 1])
}

fn skip_spaces(chars: &[char], mut at: usize) -> usize {
    while at < chars.len() && js::is_whitespace(chars[at]) {
        at += 1;
    }
    at
}

fn line_end(chars: &[char], mut at: usize) -> usize {
    while at < chars.len() && !is_line_terminator(chars[at]) {
        at += 1;
    }
    at
}

/// Whether `word` starts at `chars[at]`, ignoring ASCII case as a non-Unicode `/i` does.
fn ascii_word_at(chars: &[char], at: usize, word: &str) -> bool {
    let len = word.chars().count();
    at + len <= chars.len() && chars[at..at + len].iter().zip(word.chars()).all(|(a, b)| a.eq_ignore_ascii_case(&b))
}

/// `text.replace(pattern, "")` for a global multiline pattern anchored at `^`:
/// `matched` says where a match starting at a line start ends.
fn remove_line_matches(text: &str, matched: impl Fn(&[char], usize) -> Option<usize>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        match at_line_start(&chars, at).then(|| matched(&chars, at)).flatten().filter(|end| *end > at) {
            Some(end) => at = end,
            None => {
                out.push(chars[at]);
                at += 1;
            }
        }
    }
    out
}

/// The brief's open questions, as
/// `/^##+\s*(?:Open questions|Questions)\s*$([\s\S]*?)(?=^##+\s|(?![\s\S]))/im` finds them,
/// trimmed and without list markers.
fn brief_questions(body: &str) -> String {
    let chars: Vec<char> = body.chars().collect();
    let heading_at = |at: usize| {
        let hashes = chars[at..].iter().take_while(|ch| **ch == '#').count();
        (at_line_start(&chars, at) && hashes >= 2).then_some(at + hashes)
    };
    let section = (0..chars.len()).find_map(|at| {
        let mut cursor = skip_spaces(&chars, heading_at(at)?);
        if ascii_word_at(&chars, cursor, "open questions") {
            cursor += "open questions".len();
        } else if ascii_word_at(&chars, cursor, "questions") {
            cursor += "questions".len();
        } else {
            return None;
        }
        let spaces = skip_spaces(&chars, cursor);
        let start = (cursor..=spaces).rev().find(|end| *end == chars.len() || is_line_terminator(chars[*end]))?;
        let end = (start..=chars.len())
            .find(|end| *end == chars.len() || heading_at(*end).is_some_and(|after| after < chars.len() && js::is_whitespace(chars[after])))
            .unwrap_or(chars.len());
        Some(chars[start..end].iter().collect::<String>())
    });
    let value = js::trim(section.as_deref().unwrap_or_default()).to_string();
    let unlisted = remove_line_matches(&value, |chars, at| {
        let marker = matches!(chars.get(at), Some('-' | '*'));
        let end = skip_spaces(chars, at + 1);
        (marker && end > at + 1).then_some(end)
    });
    js::trim(&unlisted).to_string()
}

/// One readable sentence for a version in the transcript.
fn artifact_summary(version: &DesignVersionView) -> String {
    let artifact = &version.artifact;
    if version.stage == DesignStage::Directions {
        let names: Vec<String> = match artifact.options.as_ref().filter(|options| !options.is_empty()) {
            Some(options) => options.iter().map(|option| option.name.clone()).collect(),
            None => artifact.directions.iter().flatten().map(|direction| direction.name.clone()).collect(),
        };
        if !names.is_empty() {
            return format!(
                "I worked out {} designs: {}. The design canvas has the previews; pick one there.",
                names.len(),
                names.join(", ")
            );
        }
    }
    if artifact.format == DesignArtifactFormat::Html {
        return format!("{}. The interactive prototype is ready in the Spec tab of the canvas.", artifact.title);
    }
    // `/^#{1,6}\s+.*$/gm`, then `/^_.*_$/gm`.
    let unheaded = remove_line_matches(&artifact.body, |chars, at| {
        let hashes = chars[at..].iter().take_while(|ch| **ch == '#').count();
        if !(1..=6).contains(&hashes) {
            return None;
        }
        let spaces = skip_spaces(chars, at + hashes);
        (spaces > at + hashes).then(|| line_end(chars, spaces))
    });
    let clean = remove_line_matches(&unheaded, |chars, at| {
        let end = line_end(chars, at);
        (end >= at + 2 && chars[at] == '_' && chars[end - 1] == '_').then_some(end)
    });
    let clean = js::trim(&clean);
    if clean.is_empty() {
        return artifact.title.clone();
    }
    // The first part of `split(/\n\s*\n/)`: a paragraph ends at a blank line.
    let chars: Vec<char> = clean.chars().collect();
    let mut end = chars.len();
    let mut at = 0;
    while at < chars.len() {
        if !js::is_whitespace(chars[at]) {
            at += 1;
            continue;
        }
        let run = skip_spaces(&chars, at);
        if chars[at..run].iter().filter(|ch| **ch == '\n').count() >= 2 {
            end = at;
            break;
        }
        at = run;
    }
    let paragraph = js::trim(&chars[..end].iter().collect::<String>()).to_string();
    let ellipsis = if js::length(&paragraph) > 320 { "…" } else { "" };
    format!("{}. {}{ellipsis}", artifact.title, js::truncate(&paragraph, 320))
}

/// The turn a version's notes came from: the newest earlier turn of its stage that carried them.
fn execution_for_notes<'a>(version: &DesignVersionView, executions: &'a [DesignExecutionView]) -> Option<&'a DesignExecutionView> {
    let notes = js::trim(&version.notes);
    if notes.is_empty() {
        return None;
    }
    let ms = |at: &str| js::parse_date_ms(at).unwrap_or(f64::NAN);
    let version_at = ms(&version.created_at);
    let mut matching: Vec<&DesignExecutionView> = executions
        .iter()
        .filter(|execution| execution.stage == version.stage && js::trim(&execution.notes) == notes && ms(&execution.created_at) <= version_at)
        .collect();
    matching.sort_by(|a, b| ms(&b.created_at).partial_cmp(&ms(&a.created_at)).unwrap_or(std::cmp::Ordering::Equal));
    matching.first().copied()
}

fn entry(
    id: String,
    role: DesignConversationRole,
    kind: DesignConversationKind,
    body: String,
    stage: Option<DesignStage>,
    version_id: Option<String>,
    created_at: String,
) -> DesignConversationEntry {
    DesignConversationEntry { id, role, kind, body, stage, version_id, turn_id: None, questions: None, answered: None, created_at }
}

fn build_conversation(
    row: &DbRow,
    versions: &[DesignVersionView],
    gates: &[DesignGateDecisionView],
    executions: &[DesignExecutionView],
) -> Vec<DesignConversationEntry> {
    use DesignConversationKind as Kind;
    use DesignConversationRole as Role;
    let created_at = nullable(row, "created_at").unwrap_or_else(js::now_iso);
    let mut entries = vec![entry("brief".into(), Role::User, Kind::Brief, text(row, "brief"), None, None, created_at)];
    // A turn that carried reviewer text is the message; a version supplies one only when no turn recorded it.
    let mut version_by_execution: HashMap<&str, &DesignVersionView> = HashMap::new();
    for version in versions {
        if let Some(execution) = execution_for_notes(version, executions) {
            version_by_execution.insert(&execution.id, version);
        }
    }
    for execution in executions {
        if js::trim(&execution.notes).is_empty() {
            continue;
        }
        let version_id = version_by_execution.get(execution.id.as_str()).map(|version| version.id.clone());
        entries.push(DesignConversationEntry {
            turn_id: Some(Some(execution.id.clone())),
            ..entry(format!("note-{}", execution.id), Role::User, Kind::Message, execution.notes.clone(), Some(execution.stage), version_id, execution.created_at.clone())
        });
    }
    for version in versions {
        if !js::trim(&version.notes).is_empty() && execution_for_notes(version, executions).is_none() {
            entries.push(DesignConversationEntry {
                turn_id: Some(None),
                ..entry(format!("note-{}", version.id), Role::User, Kind::Message, version.notes.clone(), Some(version.stage), Some(version.id.clone()), version.created_at.clone())
            });
        }
        let body = if version.stage == DesignStage::Brief {
            "I wrote the discovery brief and listed the questions I need answered before drawing designs.".to_string()
        } else {
            artifact_summary(version)
        };
        entries.push(entry(format!("stage-{}", version.id), Role::Agent, Kind::Stage, body, Some(version.stage), Some(version.id.clone()), version.created_at.clone()));
        if version.stage == DesignStage::Brief {
            let questions = brief_questions(&version.artifact.body);
            if !questions.is_empty() {
                entries.push(entry(format!("questions-{}", version.id), Role::Agent, Kind::Question, questions, Some(version.stage), Some(version.id.clone()), version.created_at.clone()));
            }
        }
    }
    for decision in gates {
        let gate = decision.gate.as_str().to_uppercase();
        let note = if decision.note.is_empty() { String::new() } else { format!(" {}", decision.note) };
        let approved = decision.decision == DesignGateDecision::Approved;
        let body = if approved {
            let direction = decision.direction_id.as_deref().filter(|id| !id.is_empty()).map(|id| format!(" — {id}")).unwrap_or_default();
            format!("{gate} approved{direction}.{note}")
        } else {
            format!("{gate} rejected.{note}")
        };
        let kind = if approved && decision.gate == DesignGate::G2 { Kind::Handoff } else { Kind::Gate };
        entries.push(entry(format!("gate-{}", decision.id), Role::System, kind, body, gate_stage(decision.gate), Some(decision.version_id.clone()), decision.created_at.clone()));
    }
    // One row per turn that stopped on questions; a later turn answers them.
    for (index, execution) in executions.iter().enumerate() {
        let Some(questions) = execution.questions.as_ref().filter(|questions| !questions.is_empty()) else { continue };
        if execution.status != DesignExecutionStatus::Completed {
            continue;
        }
        let at = execution.finished_at.clone().flatten().unwrap_or_else(|| execution.created_at.clone());
        entries.push(DesignConversationEntry {
            turn_id: Some(Some(execution.id.clone())),
            questions: Some(questions.clone()),
            answered: Some(index < executions.len() - 1),
            ..entry(format!("questions-{}", execution.id), Role::Agent, Kind::Question, design_questions_text(questions), Some(execution.stage), None, at)
        });
    }
    for execution in executions {
        if !matches!(execution.status, DesignExecutionStatus::Failed | DesignExecutionStatus::Cancelled) {
            continue;
        }
        let body = format!("The {} run {}. {}", execution.stage.label(), execution.status.as_str(), execution.error.as_deref().unwrap_or_default());
        entries.push(entry(format!("error-{}", execution.id), Role::System, Kind::Error, js::trim(&body).to_string(), Some(execution.stage), None, execution.created_at.clone()));
    }
    entries.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    entries
}

struct Progress {
    awaiting_gate: Option<DesignGate>,
    next_stage: Option<DesignStage>,
}

fn derive_progress(versions: &[DesignVersionView], gates: &[DesignGateDecisionView], status: &str) -> Progress {
    if status == "handed_off" {
        return Progress { awaiting_gate: None, next_stage: None };
    }
    let progress = |awaiting_gate, next_stage| Progress { awaiting_gate, next_stage: Some(next_stage) };
    let produced = |stage| latest_version(versions, stage).is_some();
    let approved = |gate| approved_gate(gates, gate).is_some();
    if !approved(DesignGate::G1) {
        return progress(produced(DesignStage::Brief).then_some(DesignGate::G1), DesignStage::Brief);
    }
    if !produced(DesignStage::Critique) {
        return progress(None, DesignStage::Critique);
    }
    if !produced(DesignStage::Directions) {
        return progress(None, DesignStage::Directions);
    }
    if !approved(DesignGate::G2) {
        return progress(Some(DesignGate::G2), DesignStage::Directions);
    }
    if !produced(DesignStage::Spec) {
        return progress(None, DesignStage::Spec);
    }
    if !approved(DesignGate::G3) {
        return progress(Some(DesignGate::G3), DesignStage::Spec);
    }
    progress(None, DesignStage::Handoff)
}

fn build_view(
    row: &DbRow,
    versions: Vec<DesignVersionView>,
    gates: Vec<DesignGateDecisionView>,
    selection_rows: &[DbRow],
) -> anyhow::Result<DesignReviewView> {
    let status = text(row, "status");
    let progress = derive_progress(&versions, &gates, &status);
    let mut stage_versions: IndexMap<DesignStage, Vec<DesignVersionView>> =
        DesignStage::ALL.iter().map(|stage| (*stage, Vec::new())).collect();
    for version in &versions {
        stage_versions.entry(version.stage).or_default().push(version.clone());
    }
    for list in stage_versions.values_mut() {
        list.sort_by_key(|version| version.version);
    }
    let pinned_spec_version_id = nullable(row, "pinned_spec_version_id");
    let pinned_spec = pinned_spec_version_id.as_ref().and_then(|id| versions.iter().find(|version| &version.id == id)).cloned();
    let pack_id = nullable(row, "pack_id");
    let pack_name = match design_skill_pack(pack_id.as_deref()) {
        Some(pack) => Some(pack.name.clone()),
        None => pack_id.as_ref().filter(|id| !id.is_empty()).map(|id| format!("Unregistered pack ({id})")),
    };
    let mode: DesignOutputMode = cast(&text(row, "mode"))?;
    let session = build_session(row, &versions, &gates, selection_rows, mode);
    Ok(DesignReviewView {
        summary: DesignReviewSummary {
            id: text(row, "id"),
            project_id: text(row, "project_id"),
            project_task_id: nullable(row, "project_task_id"),
            project_task_title: nullable(row, "project_task_title"),
            design_for_task_id: nullable(row, "design_for_task_id"),
            design_for_task_title: nullable(row, "design_for_task_title"),
            intent: normalize_design_intent(row.get("intent")),
            title: text(row, "title"),
            mode,
            mode_label: mode.label(),
            pack_id,
            pack_name,
            status: cast::<DesignReviewStatus>(&status)?,
            stage: cast(&text(row, "stage"))?,
            design_count: normalize_design_count(row.get("design_count").unwrap_or(&Value::Null), DESIGN_DEFAULT_COUNT),
            session,
            awaiting_gate: progress.awaiting_gate,
            pinned_spec_version_id,
            handoff_project_task_id: nullable(row, "handoff_project_task_id"),
            updated_at: nullable(row, "updated_at").unwrap_or_else(js::now_iso),
        },
        brief: text(row, "brief"),
        grounding: Some(normalize_design_grounding(row.get("grounding"))),
        stage_versions,
        versions,
        gates,
        next_stage: progress.next_stage,
        chosen_direction_id: nullable(row, "chosen_direction_id"),
        chosen_direction_version_id: nullable(row, "chosen_direction_version_id"),
        pinned_spec,
        handoff_version_id: nullable(row, "handoff_version_id"),
        last_error: nullable(row, "last_error"),
        executions: None,
        conversation: None,
        created_at: nullable(row, "created_at").unwrap_or_else(js::now_iso),
    })
}

const REVIEW_SELECT: &str = "select r.*, t.title as project_task_title, f.title as design_for_task_title
   from design_reviews r
   left join project_tasks t on t.id = r.project_task_id
   left join project_tasks f on f.id = r.design_for_task_id";

async fn rows_for(db: &PgPool, sql: &str, review_ids: &[String]) -> anyhow::Result<Vec<DbRow>> {
    Ok(sqlx::query(sql).bind(review_ids).fetch_all(db).await?.iter().map(node_row).collect())
}

type History = (Vec<DesignVersionView>, Vec<DesignGateDecisionView>, Vec<DbRow>);

/// Reviews' versions, gate decisions and carry-forward decisions, in stored order.
async fn load_history(db: &PgPool, review_ids: &[String]) -> anyhow::Result<History> {
    let versions = rows_for(db, "select * from design_versions where review_id = any($1) order by created_at asc, version asc", review_ids).await?;
    let gates = rows_for(db, "select * from design_gate_decisions where review_id = any($1) order by created_at asc", review_ids).await?;
    let selections = rows_for(db, "select * from design_direction_decisions where review_id = any($1) order by created_at asc", review_ids).await?;
    Ok((
        versions.iter().map(map_version).collect::<anyhow::Result<_>>()?,
        gates.iter().map(map_gate).collect::<anyhow::Result<_>>()?,
        selections,
    ))
}

fn map_execution(row: &DbRow) -> anyhow::Result<DesignExecutionView> {
    let questions = match stored_json(row.get("questions").unwrap_or(&Value::Null)) {
        Value::Array(items) if !items.is_empty() => Some(serde_json::from_value::<Vec<DesignQuestion>>(Value::Array(items))?),
        _ => None,
    };
    let request = stored_json(row.get("request").unwrap_or(&Value::Null));
    Ok(DesignExecutionView {
        id: text(row, "id"),
        stage: cast(&text(row, "stage"))?,
        status: cast(&text(row, "status"))?,
        harness: text(row, "harness"),
        model: Some(js::to_string(request.get("model")).unwrap_or_default()),
        notes: text(row, "notes"),
        progress: text(row, "progress"),
        error: nullable(row, "error"),
        questions,
        created_at: text(row, "created_at"),
        finished_at: Some(nullable(row, "finished_at")),
    })
}

/// One review with every version, gate decision, run and transcript row.
pub async fn load_design_review_view(db: &PgPool, review_id: &str) -> anyhow::Result<Option<DesignReviewView>> {
    ensure_legacy_design_reviews_migrated(db).await?;
    let Some(row) = sqlx::query(&format!("{REVIEW_SELECT} where r.id = $1")).bind(review_id).fetch_optional(db).await? else {
        return Ok(None);
    };
    let row = node_row(&row);
    let (versions, gates, selections) = load_history(db, &[review_id.to_string()]).await?;
    let mut view = build_view(&row, versions, gates, &selections)?;
    let executions: Vec<DesignExecutionView> = sqlx::query(
        "select t.*, t.adapter as harness, t.data->>'stage' as stage, t.data->'request' as request,
                coalesce(t.data->>'notes', '') as notes, t.data->'questions' as questions
           from chat_turns t where t.review_id = $1 order by t.created_at asc, t.id asc",
    )
    .bind(review_id)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| map_execution(&node_row(row)))
    .collect::<anyhow::Result<_>>()?;
    view.conversation = Some(build_conversation(&row, &view.versions, &view.gates, &executions));
    view.executions = Some(executions);
    Ok(Some(view))
}

/// Which reviews a list asks for; `project_task_id` also matches the feature a review serves.
#[derive(Default)]
pub struct DesignReviewFilter {
    pub project_id: Option<String>,
    pub project_task_id: Option<String>,
    pub design_for_task_id: Option<String>,
}

pub async fn list_design_review_summaries(db: &PgPool, filter: &DesignReviewFilter) -> anyhow::Result<Vec<DesignReviewSummary>> {
    ensure_legacy_design_reviews_migrated(db).await?;
    let mut clauses = Vec::new();
    let mut params: Vec<&str> = Vec::new();
    if let Some(project_id) = &filter.project_id {
        params.push(project_id);
        clauses.push(format!("r.project_id = ${}", params.len()));
    }
    if let Some(task_id) = &filter.project_task_id {
        params.push(task_id);
        clauses.push(format!("(r.project_task_id = ${0} or r.design_for_task_id = ${0})", params.len()));
    }
    if let Some(task_id) = &filter.design_for_task_id {
        params.push(task_id);
        clauses.push(format!("r.design_for_task_id = ${}", params.len()));
    }
    let filter_sql = if clauses.is_empty() { String::new() } else { format!("where {}", clauses.join(" and ")) };
    let sql = format!("{REVIEW_SELECT} {filter_sql} order by r.updated_at desc");
    let mut query = sqlx::query(&sql);
    for param in params {
        query = query.bind(param);
    }
    let review_rows: Vec<DbRow> = query.fetch_all(db).await?.iter().map(node_row).collect();
    if review_rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = review_rows.iter().map(|row| text(row, "id")).collect();
    let (versions, gates, selections) = load_history(db, &ids).await?;
    review_rows
        .iter()
        .map(|row| {
            let id = text(row, "id");
            let own_versions = versions.iter().filter(|version| version.review_id == id).cloned().collect();
            let own_gates = gates.iter().filter(|gate| gate.review_id == id).cloned().collect();
            let own_selections: Vec<DbRow> = selections.iter().filter(|selection| text(selection, "review_id") == id).cloned().collect();
            Ok(build_view(row, own_versions, own_gates, &own_selections)?.summary)
        })
        .collect()
}

/* ------------------------------------------------------------------ */
/* Writes that start no run                                            */
/* ------------------------------------------------------------------ */

/// `{ review }` as it reads after a write; a review deleted meanwhile answers `{}`.
async fn review_result(db: &PgPool, review_id: &str) -> anyhow::Result<Value> {
    Ok(match load_design_review_view(db, review_id).await? {
        Some(review) => json!({ "review": review }),
        None => json!({}),
    })
}

async fn has_active_turn(db: &PgPool, review_id: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query("select id from chat_turns where review_id = $1 and status in ('queued','running')")
        .bind(review_id)
        .fetch_optional(db)
        .await?
        .is_some())
}

/// `design.count.set`: the breadth of the next directions iteration; earlier versions stay as they are.
pub async fn set_design_count(db: &PgPool, input: &DesignCountSet) -> anyhow::Result<Result<Value, String>> {
    let status: Option<String> =
        sqlx::query_scalar("select status from design_reviews where id = $1").bind(&input.review_id).fetch_optional(db).await?;
    let Some(status) = status else { return Ok(Err("Unknown design review".into())) };
    if status == "handed_off" {
        return Ok(Err("This design is handed off; the requested count is closed.".into()));
    }
    if has_active_turn(db, &input.review_id).await? {
        return Ok(Err("Wait for the current design iteration before changing the count.".into()));
    }
    sqlx::query("update design_reviews set design_count = $2, updated_at = now() where id = $1")
        .bind(&input.review_id)
        .bind(input.count as i32)
        .execute(db)
        .await?;
    Ok(Ok(review_result(db, &input.review_id).await?))
}

/// `design.direction.decide`: keep or discard one direction of the latest set, until G2 chooses.
pub async fn decide_design_direction(db: &PgPool, input: &DesignDirectionDecide, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let Some(review) = load_design_review_view(db, &input.review_id).await? else { return Ok(Err("Unknown design review".into())) };
    if review.summary.status == DesignReviewStatus::HandedOff {
        return Ok(Err("This design is handed off; its directions are closed.".into()));
    }
    let active = |job: &DesignExecutionView| matches!(job.status, DesignExecutionStatus::Queued | DesignExecutionStatus::Running);
    if review.executions.iter().flatten().any(active) {
        return Ok(Err("Wait for the current design iteration before selecting directions.".into()));
    }
    if approved_gate(&review.gates, DesignGate::G2).is_some() {
        return Ok(Err("G2 has already chosen a direction; its carry-forward decisions are locked.".into()));
    }
    let Some(latest) = latest_version(&review.versions, DesignStage::Directions) else {
        return Ok(Err("There are no designs to select yet.".into()));
    };
    if input.version_id.as_ref().is_some_and(|id| *id != latest.id) {
        return Ok(Err("Only the latest directions iteration can be selected; earlier sets remain in History.".into()));
    }
    if direction_name(Some(latest), &input.direction_id).is_none() {
        return Ok(Err(format!("\"{}\" is not a direction in the latest set.", input.direction_id)));
    }
    sqlx::query(
        "insert into design_direction_decisions (id, review_id, version_id, direction_id, decision, note, actor_id)
         values ($1,$2,$3,$4,$5,$6,$7)
         on conflict (version_id, direction_id) do update
           set decision = excluded.decision, note = excluded.note, actor_id = excluded.actor_id, created_at = now()",
    )
    .bind(new_id("dsel"))
    .bind(&input.review_id)
    .bind(&latest.id)
    .bind(&input.direction_id)
    .bind(input.decision.as_str())
    .bind(js::trim(&input.note))
    .bind(actor_id)
    .execute(db)
    .await?;
    Ok(Ok(review_result(db, &input.review_id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_questions_read_the_section_like_the_regex() {
        assert_eq!(brief_questions("# Brief\n\n## Open questions\n- Who?\n* Why?\n\n## Risks\nNone"), "Who?\nWhy?");
        assert_eq!(brief_questions("Intro.\n##   QUESTIONS   \n\n  - one\n-two\n## Next"), "one\n-two");
        assert_eq!(brief_questions("##Questions\nnot a heading line"), "not a heading line");
        assert_eq!(brief_questions("## Questions are open\n- x"), "");
        assert_eq!(brief_questions("## Questions\n- \n- last"), "last");
    }

    #[test]
    fn interactive_html_needs_a_control() {
        assert!(html_is_interactive("<div><BUTTON>Pay</BUTTON></div>"));
        assert!(html_is_interactive("<div onClick =\"go()\">x</div>"));
        assert!(html_is_interactive("< script>1</script>"));
        assert!(!html_is_interactive("<main><abbr>x</abbr><p>text</p></main>"));
        assert!(!html_is_interactive("<\u{17F}cript>"));
    }
}
