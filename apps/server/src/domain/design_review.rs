//! What a project can run for a design review. Port of
//! `loadDesignCapabilities` in `apps/api/src/domain/design-review.ts`; the
//! reviews themselves (their read model and every write) are still the
//! TypeScript API's.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::design_review::{
    design_mode_definitions, design_skill_packs, DesignBuiltinOffering, DesignCapabilityView, DesignHarnessCapability,
    DesignHarnessNeed, DesignModeOffering, DesignOutputMode, DesignPackModeOffering, DesignPackOffering,
};
use autopilot_contracts::harness::HarnessStatus;
use autopilot_contracts::harnesses::{harness_catalog, harness_definitions};
use autopilot_contracts::js;
use autopilot_contracts::views::{project_allows_harness, project_harness_policy};
use serde_json::Value;
use sqlx::{PgPool, Row};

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
