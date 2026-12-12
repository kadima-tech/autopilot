use autopilot_contracts::harness::{
    empty_harness_model_catalog, normalize_harness_model, HarnessModel, HarnessModelCatalog, HarnessModelStatus, HARNESS_DEFAULT_MODEL,
};
use autopilot_contracts::js;
use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::domain::runtime_capabilities::offered_capabilities;

fn record_of(value: &Value) -> Option<&Map<String, Value>> {
    value.as_object()
}

/// At most 240 UTF-16 units.
fn clean(value: Option<&Value>) -> Option<String> {
    let text = js::trim(value?.as_str()?);
    (!text.is_empty()).then(|| js::truncate(text, 240))
}

fn first_defined<'a>(row: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| row.get(*key).filter(|value| !value.is_null()))
}

fn safe_model(value: &Value) -> Option<HarnessModel> {
    if value.is_string() {
        let id = clean(Some(value))?;
        return Some(HarnessModel { label: id.clone(), id, description: None, default: None });
    }
    let row = record_of(value)?;
    let id = clean(first_defined(row, &["id", "model", "slug", "value", "name"]))?;
    let label = clean(first_defined(row, &["label", "displayName", "display_name", "name"])).unwrap_or_else(|| id.clone());
    let description = clean(first_defined(row, &["description", "summary"]));
    Some(HarnessModel {
        id,
        label,
        description: description.map(Some),
        default: (row.get("default") == Some(&Value::Bool(true))).then_some(true),
    })
}

fn status_of(value: Option<&Value>) -> HarnessModelStatus {
    match value.and_then(Value::as_str) {
        Some("ok") => HarnessModelStatus::Ok,
        Some("error") => HarnessModelStatus::Error,
        _ => HarnessModelStatus::Unavailable,
    }
}

pub fn safe_model_catalog(value: &Value, detail: Option<&str>) -> HarnessModelCatalog {
    let Some(row) = record_of(value) else {
        return empty_harness_model_catalog(
            Some(detail.unwrap_or("No live model list has been reported for this harness.")),
            None,
        );
    };
    let status = status_of(row.get("status"));
    let mut models: Vec<HarnessModel> = Vec::new();
    if let Some(Value::Array(raw)) = row.get("models") {
        for model in raw.iter().filter_map(safe_model) {
            if !models.iter().any(|seen| seen.id == model.id) {
                models.push(model);
            }
        }
    }
    let checked_at = row.get("checkedAt").and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
    let reported_detail = row
        .get("detail")
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let stale = row.get("stale") == Some(&Value::Bool(true));
    // A successful probe with no models is surfaced as unavailable so the UI offers a retry.
    if status == HarnessModelStatus::Ok && models.is_empty() {
        return HarnessModelCatalog {
            status: HarnessModelStatus::Unavailable,
            models,
            stale,
            checked_at,
            detail: Some(detail.unwrap_or("The harness returned no supported models.").to_string()),
        };
    }
    HarnessModelCatalog { status, models, stale, checked_at, detail: reported_detail.or(detail.map(str::to_string)) }
}

fn legacy_catalog(adapter: &str, models: Option<&Value>) -> Option<HarnessModelCatalog> {
    let Some(Value::Array(models)) = models else { return None };
    let prefix = format!("{adapter}/");
    let rows: Vec<HarnessModel> = models
        .iter()
        .filter_map(Value::as_str)
        .map(js::trim)
        .filter_map(|value| value.strip_prefix(&prefix))
        .filter(|id| !id.is_empty() && *id != HARNESS_DEFAULT_MODEL)
        .map(|id| HarnessModel { id: id.to_string(), label: id.to_string(), description: None, default: None })
        .collect();
    (!rows.is_empty()).then(|| HarnessModelCatalog {
        status: HarnessModelStatus::Ok,
        models: rows,
        stale: false,
        checked_at: None,
        detail: Some("Reported by the runtime's legacy model capability.".to_string()),
    })
}

fn rank(catalog: &HarnessModelCatalog) -> u8 {
    match catalog.status {
        HarnessModelStatus::Ok => 3,
        _ if !catalog.models.is_empty() => 2,
        HarnessModelStatus::Error => 1,
        _ => 0,
    }
}

/// The better-ranked report's status, with every model either report lists.
fn merge_reports(current: &HarnessModelCatalog, next: HarnessModelCatalog) -> HarnessModelCatalog {
    let (mut merged, other) = if rank(&next) > rank(current) { (next, current.clone()) } else { (current.clone(), next) };
    for model in other.models {
        if !merged.models.iter().any(|have| have.id == model.id) {
            merged.models.push(model);
        }
    }
    merged
}

/// Per adapter, every model any runtime reports, under the best-ranked runtime's status.
pub fn catalogs_from_runtimes(capabilities: &[Value]) -> IndexMap<String, HarnessModelCatalog> {
    let mut by_adapter: IndexMap<String, HarnessModelCatalog> = IndexMap::new();
    for reported in capabilities {
        let caps = offered_capabilities(reported);
        let legacy_models = caps.get("models");
        if let Some(Value::Array(harnesses)) = caps.get("harnesses") {
            for harness in harnesses.iter().filter_map(record_of) {
                let Some(adapter) = clean(harness.get("adapter")).or_else(|| clean(harness.get("id"))) else { continue };
                if adapter == "scripted" {
                    continue;
                }
                let catalog = safe_model_catalog(harness.get("models").unwrap_or(&Value::Null), None);
                let merged = match by_adapter.get(&adapter) {
                    Some(current) => merge_reports(current, catalog),
                    None => catalog,
                };
                by_adapter.insert(adapter, merged);
            }
        }
        if let Some(Value::Array(adapters)) = caps.get("adapters") {
            for raw in adapters {
                let Some(adapter) = clean(Some(raw)) else { continue };
                if adapter == "scripted" || by_adapter.contains_key(&adapter) {
                    continue;
                }
                if let Some(catalog) = legacy_catalog(&adapter, legacy_models) {
                    by_adapter.insert(adapter, catalog);
                }
            }
        }
    }
    by_adapter
}

/// Missing is an explicit unavailable state.
pub fn catalog_for_adapter(catalogs: &IndexMap<String, HarnessModelCatalog>, adapter: &str) -> HarnessModelCatalog {
    catalogs.get(adapter).cloned().unwrap_or_else(|| {
        empty_harness_model_catalog(Some(&format!("No live model list has been reported for \"{adapter}\".")), None)
    })
}

fn lists_models(catalog: &HarnessModelCatalog) -> bool {
    catalog.status == HarnessModelStatus::Ok || !catalog.models.is_empty()
}

fn find_model<'a>(catalog: &'a HarnessModelCatalog, normalized: &str) -> Option<&'a HarnessModel> {
    let exact = catalog.models.iter().find(|model| model.id == normalized);
    let by_label: Vec<_> = catalog.models.iter().filter(|model| model.label.to_lowercase() == normalized.to_lowercase()).collect();
    exact.or(if by_label.len() == 1 { Some(by_label[0]) } else { None })
}

/// False only when the runtime lists models for the adapter and the run's model is not one of them.
pub fn runtime_offers_model(capabilities: &Value, adapter: &str, model: Option<&str>) -> bool {
    let Some(normalized) = normalize_harness_model(model, Some(adapter)) else { return true };
    if normalized == HARNESS_DEFAULT_MODEL {
        return true;
    }
    let catalogs = catalogs_from_runtimes(std::slice::from_ref(capabilities));
    let stored = js::trim(model.unwrap_or_default());
    catalogs.get(adapter).is_none_or(|catalog| !lists_models(catalog) || find_model(catalog, &normalized).or_else(|| find_model(catalog, stored)).is_some())
}

/// `<adapter>/<model>`, or `None` when nothing was chosen and the caller decides on a default.
pub type ModelValidation = Result<Option<String>, String>;

/// An explicit default is always accepted; an unavailable list accepts the model unverified.
pub fn validate_model_choice(adapter: &str, requested: Option<&str>, catalog: &HarnessModelCatalog) -> ModelValidation {
    let Some(normalized) = normalize_harness_model(requested, Some(adapter)) else { return Ok(None) };
    let qualified = |id: &str| if id.starts_with(&format!("{adapter}/")) { id.to_string() } else { format!("{adapter}/{id}") };
    if normalized == HARNESS_DEFAULT_MODEL {
        return Ok(Some(format!("{adapter}/{HARNESS_DEFAULT_MODEL}")));
    }
    if lists_models(catalog) {
        let Some(found) = find_model(catalog, &normalized) else {
            let stale = if catalog.stale { " (the list may be stale)" } else { "" };
            let alternatives = catalog.models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>().join(", ");
            return Err(format!("\"{normalized}\" is not a model {adapter} currently reports{stale}. Choose one of: {alternatives}"));
        };
        return Ok(Some(qualified(&found.id)));
    }
    Ok(Some(qualified(&normalized)))
}

/// A refresh that came back empty keeps the last list, marked stale.
pub fn merge_model_catalog_with_last_known(previous: &Value, next: &Value) -> Value {
    let models = |catalog: &Value| catalog.get("models").and_then(Value::as_array).map(Vec::len);
    if previous.is_null() || models(previous) == Some(0) {
        return next.clone();
    }
    if next.get("status").and_then(Value::as_str) == Some("ok") || models(next).is_some_and(|count| count > 0) {
        return next.clone();
    }
    let detail = js::to_string(next.get("detail")).unwrap_or_else(|| "The model list could not be refreshed.".to_string());
    let detail = if detail.to_lowercase().contains("may be stale") {
        next.get("detail").filter(|value| !value.is_null()).cloned().unwrap_or(Value::String(detail))
    } else {
        Value::String(format!("{detail} Showing the last known list, which may be stale."))
    };
    let mut merged = previous.as_object().cloned().unwrap_or_default();
    match next.get("status") {
        Some(status) => merged.insert("status".into(), status.clone()),
        None => merged.shift_remove("status"),
    };
    merged.insert("stale".into(), Value::Bool(true));
    merged.insert("detail".into(), detail);
    Value::Object(merged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_model_is_checked_against_the_live_list_only_when_there_is_one() {
        let catalog = safe_model_catalog(&json!({ "status": "ok", "models": ["sonnet", { "id": "opus", "label": "Opus" }] }), None);
        assert_eq!(validate_model_choice("claude", Some("claude/sonnet"), &catalog), Ok(Some("claude/sonnet".into())));
        assert_eq!(validate_model_choice("claude", Some("OPUS"), &catalog), Ok(Some("claude/opus".into())));
        assert_eq!(validate_model_choice("claude", Some(" "), &catalog), Ok(None));
        assert_eq!(validate_model_choice("claude", Some("harness-default"), &catalog), Ok(Some("claude/default".into())));
        assert_eq!(
            validate_model_choice("claude", Some("gpt"), &catalog),
            Err("\"gpt\" is not a model claude currently reports. Choose one of: sonnet, opus".into())
        );
        let unknown = safe_model_catalog(&Value::Null, None);
        assert_eq!(validate_model_choice("claude", Some("gpt"), &unknown), Ok(Some("claude/gpt".into())));
    }

    #[test]
    fn a_model_only_one_runtime_reports_is_accepted_and_only_that_runtime_offers_it() {
        crate::plugins::register_builtin_harnesses();
        let opencode = |models: Value| json!({ "adapters": ["opencode"], "harnesses": [{ "id": "opencode", "adapter": "opencode", "models": { "status": "ok", "models": models } }] });
        let hosted = opencode(json!(["opencode/big-pickle"]));
        let local = opencode(json!(["opencode/big-pickle", "ollama/qwen4:35b-a3b-nvfp4"]));
        let catalogs = catalogs_from_runtimes(&[hosted.clone(), local.clone()]);
        let catalog = catalog_for_adapter(&catalogs, "opencode");
        assert_eq!(catalog.models.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["opencode/big-pickle", "ollama/qwen4:35b-a3b-nvfp4"]);
        assert_eq!(validate_model_choice("opencode", Some("ollama/qwen4:35b-a3b-nvfp4"), &catalog), Ok(Some("opencode/ollama/qwen4:35b-a3b-nvfp4".into())));
        let stored = Some("opencode/ollama/qwen4:35b-a3b-nvfp4");
        assert!(!runtime_offers_model(&hosted, "opencode", stored));
        assert!(runtime_offers_model(&local, "opencode", stored));
        assert!(runtime_offers_model(&hosted, "opencode", Some("opencode/big-pickle")));
        assert!(runtime_offers_model(&hosted, "opencode", Some("opencode/default")));
        assert!(runtime_offers_model(&hosted, "opencode", None));
        assert!(runtime_offers_model(&json!({ "adapters": ["opencode"] }), "opencode", stored), "a runtime with no list may take it");
    }

    #[test]
    fn an_empty_refresh_keeps_the_last_known_list() {
        let previous = json!({ "status": "ok", "models": [{ "id": "a" }], "checkedAt": "x" });
        let failed = json!({ "status": "error", "models": [], "detail": "timed out" });
        assert_eq!(
            merge_model_catalog_with_last_known(&previous, &failed),
            json!({ "status": "error", "models": [{ "id": "a" }], "checkedAt": "x", "stale": true, "detail": "timed out Showing the last known list, which may be stale." })
        );
        let fresh = json!({ "status": "ok", "models": [] });
        assert_eq!(merge_model_catalog_with_last_known(&previous, &fresh), fresh);
        assert_eq!(merge_model_catalog_with_last_known(&json!({ "models": [] }), &failed), failed);
    }

    #[test]
    fn models_are_read_from_every_shape_a_harness_reports() {
        let catalog = safe_model_catalog(
            &json!({
                "status": "ok",
                "checkedAt": "2026-01-01T00:00:00.000Z",
                "models": [
                    "sonnet",
                    { "model": "opus", "displayName": "Opus", "summary": " big ", "default": true },
                    { "id": 5, "model": "ignored-because-id-is-present" },
                    { "slug": "sonnet" },
                ],
            }),
            None,
        );
        assert_eq!(catalog.status, HarnessModelStatus::Ok);
        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["sonnet", "opus"], "duplicates and non-string ids are dropped");
        assert_eq!(catalog.models[1].label, "Opus");
        assert_eq!(catalog.models[1].description, Some(Some("big".into())));
        assert_eq!(catalog.models[1].default, Some(true));
        assert_eq!(catalog.detail, None);
    }

    #[test]
    fn an_ok_probe_with_no_models_is_unavailable() {
        let catalog = safe_model_catalog(&json!({ "status": "ok", "models": [] }), None);
        assert_eq!(catalog.status, HarnessModelStatus::Unavailable);
        assert_eq!(catalog.detail.as_deref(), Some("The harness returned no supported models."));
        let missing = safe_model_catalog(&Value::Null, None);
        assert_eq!(missing.detail.as_deref(), Some("No live model list has been reported for this harness."));
    }

    #[test]
    fn the_healthiest_report_wins_and_legacy_lists_fill_gaps() {
        crate::plugins::register_builtin_harnesses();
        let failed = json!({ "harnesses": [{ "id": "claude", "adapter": "claude", "models": { "status": "error", "models": [] } }] });
        let healthy = json!({ "harnesses": [{ "id": "claude", "adapter": "claude", "models": { "status": "ok", "models": ["sonnet"] } }] });
        let legacy = json!({ "adapters": ["codex", "scripted"], "models": ["codex/gpt-5", "codex/default", "claude/x"] });
        let catalogs = catalogs_from_runtimes(&[failed, healthy, legacy]);
        assert_eq!(catalogs.keys().collect::<Vec<_>>(), vec!["claude", "codex"]);
        assert_eq!(catalogs["claude"].status, HarnessModelStatus::Ok);
        assert_eq!(catalogs["codex"].models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), vec!["gpt-5"]);
    }
}
