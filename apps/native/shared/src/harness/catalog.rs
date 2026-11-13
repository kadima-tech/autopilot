//! The live model catalog, ported from `apps/web/src/lib/models.ts`
//! (`safeCatalog`, `catalogForAdapter`, `modelSupport`, `modelOptionLabel`,
//! `catalogFreshness`) and the option and status rules of `ModelPicker.tsx`.
//!
//! A harness row's catalog is preferred while it has models; otherwise the
//! best catalog an online runtime reported in `capabilities.harnesses` (or
//! the legacy flat `capabilities.models`) is used. Absence is an explicit
//! unavailable state, never an empty success.

use super::{normalize_model, HARNESS_DEFAULT_MODEL};
use crate::api::{Harness, HarnessModel, ModelCatalog, Runtime};
use crate::present::relative_time;
use serde_json::{json, Map, Value};

/// `emptyHarnessModelCatalog`.
pub fn empty_catalog(detail: &str) -> ModelCatalog {
    ModelCatalog {
        status: "unavailable".to_owned(),
        models: Vec::new(),
        stale: false,
        checked_at: None,
        detail: Some(detail.to_owned()),
    }
}

fn clean(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn first<'a>(row: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| row.get(*key).filter(|v| !v.is_null()))
}

fn safe_model(value: &Value) -> Option<HarnessModel> {
    if let Some(text) = value.as_str() {
        let id = text.trim();
        return (!id.is_empty()).then(|| HarnessModel {
            id: id.to_owned(),
            label: id.to_owned(),
            ..Default::default()
        });
    }
    let row = value.as_object()?;
    let id = clean(first(row, &["id", "model", "slug", "value", "name"]))?;
    let label = clean(first(
        row,
        &["label", "displayName", "display_name", "name"],
    ))
    .unwrap_or_else(|| id.clone());
    Some(HarnessModel {
        description: clean(first(row, &["description", "summary"])),
        default: row.get("default") == Some(&Value::Bool(true)),
        id,
        label,
    })
}

/// `safeCatalog`: coerce a runtime report into the daemon's shape.
pub fn safe_catalog(value: Option<&Value>, detail: Option<&str>) -> ModelCatalog {
    let Some(row) = value.and_then(Value::as_object) else {
        return empty_catalog(
            detail.unwrap_or("No live model list has been reported for this harness."),
        );
    };
    let status = match row.get("status").and_then(Value::as_str) {
        Some(s @ ("ok" | "error" | "unavailable")) => s.to_owned(),
        _ => "unavailable".to_owned(),
    };
    let mut models: Vec<HarnessModel> = Vec::new();
    for raw in row
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(model) = safe_model(raw) {
            if !models.iter().any(|m| m.id == model.id) {
                models.push(model);
            }
        }
    }
    let stale = row.get("stale") == Some(&Value::Bool(true));
    let checked_at = clean(row.get("checkedAt"));
    let reported = clean(row.get("detail"));
    if status == "ok" && models.is_empty() {
        return ModelCatalog {
            status: "unavailable".to_owned(),
            models,
            stale,
            checked_at,
            detail: Some(
                reported
                    .or_else(|| detail.map(str::to_owned))
                    .unwrap_or_else(|| "The harness returned no supported models.".to_owned()),
            ),
        };
    }
    ModelCatalog {
        status,
        models,
        stale,
        checked_at,
        detail: reported.or_else(|| detail.map(str::to_owned)),
    }
}

fn catalog_rank(catalog: &ModelCatalog) -> u8 {
    if catalog.status == "ok" {
        3
    } else if !catalog.models.is_empty() {
        2
    } else if catalog.status == "error" {
        1
    } else {
        0
    }
}

fn legacy_catalog(adapter: &str, models: Option<&Value>) -> Option<ModelCatalog> {
    let prefix = format!("{adapter}/");
    let rows: Vec<HarnessModel> = models?
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|raw| raw.strip_prefix(&prefix))
        .map(str::trim)
        .filter(|id| !id.is_empty() && *id != HARNESS_DEFAULT_MODEL)
        .map(|id| HarnessModel {
            id: id.to_owned(),
            label: id.to_owned(),
            ..Default::default()
        })
        .collect();
    (!rows.is_empty()).then(|| ModelCatalog {
        status: "ok".to_owned(),
        models: rows,
        stale: false,
        checked_at: None,
        detail: Some("Reported by the runtime's legacy model capability.".to_owned()),
    })
}

/// `catalogForAdapter`: the freshest catalog the app has for one adapter.
pub fn catalog_for_adapter(
    harnesses: &[Harness],
    runtimes: &[Runtime],
    adapter: &str,
) -> ModelCatalog {
    let id = adapter.trim();
    if id.is_empty() {
        return empty_catalog("Choose a harness to see its models.");
    }
    let harness_catalog = harnesses
        .iter()
        .find(|h| h.adapter.as_deref() == Some(id) || h.id == id)
        .and_then(|h| h.models.clone());
    let mut from_runtimes: Vec<ModelCatalog> = Vec::new();
    for runtime in runtimes {
        let caps = &runtime.capabilities;
        for raw in caps
            .get("harnesses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(row) = raw.as_object() else { continue };
            if clean(first(row, &["adapter", "id"])).as_deref() != Some(id) {
                continue;
            }
            from_runtimes.push(safe_catalog(row.get("models"), None));
        }
        // A runtime that predates per-harness catalogs still reports the flat
        // model list; it is a real source, not a fabricated one.
        if from_runtimes.is_empty() {
            if let Some(legacy) = legacy_catalog(id, caps.get("models")) {
                from_runtimes.push(legacy);
            }
        }
    }
    let runtime_catalog = from_runtimes.into_iter().reduce(|best, next| {
        if catalog_rank(&next) > catalog_rank(&best) {
            next
        } else {
            best
        }
    });

    // An empty unavailable daemon row must not hide a runtime report with models.
    if let Some(harness) = &harness_catalog {
        if !harness.models.is_empty() || runtime_catalog.is_none() {
            return harness.clone();
        }
    }
    runtime_catalog.or(harness_catalog).unwrap_or_else(|| {
        empty_catalog(&format!(
            "No live model list has been reported for \"{id}\"."
        ))
    })
}

/// How a catalog reads in the picker's status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CatalogState {
    /// A live list.
    Ready,
    /// The last known list; the provider refresh failed.
    Stale,
    /// No list at all.
    Unavailable,
    /// Not ok, but not empty either: a partial or unusable report.
    Unusable,
}

pub fn catalog_state(catalog: &ModelCatalog) -> CatalogState {
    if catalog.status != "ok" && catalog.models.is_empty() {
        CatalogState::Unavailable
    } else if catalog.stale && !catalog.models.is_empty() {
        CatalogState::Stale
    } else if catalog.status == "ok" {
        CatalogState::Ready
    } else {
        CatalogState::Unusable
    }
}

/// `modelSupport`: whether a saved choice is still offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelSupport {
    Unset,
    Default,
    /// The live list could not be read, so the value cannot be checked.
    Unknown(String),
    Supported,
    Unsupported(String),
}

pub fn model_support(adapter: &str, value: &str, catalog: &ModelCatalog) -> ModelSupport {
    if adapter.trim().is_empty() {
        return ModelSupport::Unset;
    }
    let Some(normalized) = normalize_model(value, adapter) else {
        return ModelSupport::Unset;
    };
    if normalized == HARNESS_DEFAULT_MODEL {
        return ModelSupport::Default;
    }
    let models = &catalog.models;
    if catalog.status != "ok" && models.is_empty() {
        return ModelSupport::Unknown(format!(
            "The live model list for {adapter} could not be checked, so \"{normalized}\" could not be verified. Retry the list before starting."
        ));
    }
    if models
        .iter()
        .any(|m| m.id == normalized || m.label.to_lowercase() == normalized.to_lowercase())
    {
        return ModelSupport::Supported;
    }
    let stale = if catalog.stale {
        " The list may be stale."
    } else {
        ""
    };
    let alternatives = if models.is_empty() {
        "none are currently reported".to_owned()
    } else {
        models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    ModelSupport::Unsupported(format!(
        "\"{normalized}\" is not currently reported by {adapter}.{stale} Choose one of: {alternatives}"
    ))
}

/// One option of the model select: the stored value and its label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOption {
    pub value: String,
    pub label: String,
}

/// `modelOptionLabel`.
pub fn model_option_label(model: &HarnessModel) -> String {
    let base = if !model.label.is_empty() && model.label != model.id {
        format!("{} ({})", model.label, model.id)
    } else {
        model.id.clone()
    };
    if model.default {
        format!("{base} — reported default")
    } else {
        base
    }
}

/// The short name a trigger or status line shows for a stored value.
pub fn model_short_label(adapter: &str, value: &str, catalog: &ModelCatalog) -> String {
    match normalize_model(value, adapter) {
        None => "Not set".to_owned(),
        Some(model) if model == HARNESS_DEFAULT_MODEL => "Harness default".to_owned(),
        Some(model) => catalog
            .models
            .iter()
            .find(|m| m.id == model)
            .map(|m| {
                if m.label.is_empty() {
                    m.id.clone()
                } else {
                    m.label.clone()
                }
            })
            .unwrap_or(model),
    }
}

/// `ModelPicker`'s options in its order: not set (when allowed, or while
/// nothing is chosen), an unsupported saved value (kept, never substituted),
/// the harness default, then the live list.
pub fn model_options(
    adapter: &str,
    catalog: &ModelCatalog,
    value: &str,
    not_set: Option<&str>,
) -> Vec<ModelOption> {
    let normalized = normalize_model(value, adapter).unwrap_or_default();
    let mut options = Vec::new();
    if not_set.is_some() || normalized.is_empty() {
        options.push(ModelOption {
            value: String::new(),
            label: not_set.unwrap_or("No model chosen").to_owned(),
        });
    }
    if matches!(
        model_support(adapter, value, catalog),
        ModelSupport::Unsupported(_)
    ) {
        options.push(ModelOption {
            value: normalized.clone(),
            label: format!("{normalized} (unsupported)"),
        });
    }
    options.push(ModelOption {
        value: HARNESS_DEFAULT_MODEL.to_owned(),
        label: format!(
            "Harness default — use the {} configured model",
            if adapter.is_empty() {
                "harness"
            } else {
                adapter
            }
        ),
    });
    options.extend(catalog.models.iter().map(|model| ModelOption {
        value: model.id.clone(),
        label: model_option_label(model),
    }));
    options
}

/// `catalogFreshness`.
pub fn catalog_freshness(catalog: &ModelCatalog, now: i64) -> String {
    if catalog_state(catalog) == CatalogState::Unavailable {
        return "Not checked".to_owned();
    }
    match catalog
        .checked_at
        .as_deref()
        .map(|iso| relative_time(iso, now))
    {
        Some(when) if !when.is_empty() && catalog.stale => {
            format!("Last checked {when} · may be stale")
        }
        Some(when) if !when.is_empty() => format!("Last checked {when}"),
        _ if catalog.stale => "Last known list, check time unknown".to_owned(),
        _ => "Check time unknown".to_owned(),
    }
}

/// How a status line reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteTone {
    Error,
    Warn,
    Dim,
}

/// `ModelCatalogStatus`: the choice's problem, then the list's state. Empty
/// without a harness, where an error would be noise.
pub fn status_notes(
    adapter: &str,
    catalog: &ModelCatalog,
    support: &ModelSupport,
    now: i64,
) -> Vec<(NoteTone, String)> {
    if adapter.is_empty() {
        return Vec::new();
    }
    let mut notes = Vec::new();
    match support {
        ModelSupport::Unsupported(message) => notes.push((NoteTone::Error, message.clone())),
        ModelSupport::Unknown(message) => notes.push((NoteTone::Warn, message.clone())),
        _ => {}
    }
    let freshness = catalog_freshness(catalog, now);
    let detail = catalog.detail.clone().filter(|d| !d.trim().is_empty());
    notes.push(match catalog_state(catalog) {
        CatalogState::Unavailable => (
            NoteTone::Error,
            format!(
                "Model list unavailable. {}",
                detail.unwrap_or_else(|| format!("{adapter} could not be queried."))
            ),
        ),
        CatalogState::Stale => (
            NoteTone::Warn,
            format!(
                "Showing the last known list for {adapter}; it may be stale. {freshness}.{}",
                detail.map(|d| format!(" {d}")).unwrap_or_default()
            ),
        ),
        CatalogState::Ready => (
            NoteTone::Dim,
            format!(
                "{freshness} · {} model{}",
                catalog.models.len(),
                if catalog.models.len() == 1 { "" } else { "s" }
            ),
        ),
        CatalogState::Unusable => (
            NoteTone::Warn,
            detail.unwrap_or_else(|| format!("{adapter} did not return a usable model list.")),
        ),
    });
    notes
}

/// "Retry" when the list is missing or stale, else "Refresh".
pub fn refresh_label(catalog: &ModelCatalog) -> &'static str {
    match catalog_state(catalog) {
        CatalogState::Unavailable | CatalogState::Stale => "Retry",
        _ => "Refresh",
    }
}

/// `harness.models.refresh` for an adapter, as the web's `refreshHarnessModels`.
pub fn refresh_payload(harnesses: &[Harness], adapter: &str) -> Value {
    let mut payload = Map::new();
    if let Some(harness) = harnesses
        .iter()
        .find(|h| h.adapter.as_deref() == Some(adapter) || h.id == adapter)
    {
        if !harness.id.is_empty() {
            payload.insert("harnessId".into(), json!(harness.id));
        }
        if let Some(runtime) = &harness.runtime_id {
            payload.insert("runtimeId".into(), json!(runtime));
        }
    }
    Value::Object(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(id: &str, label: &str, default: bool) -> HarnessModel {
        HarnessModel {
            id: id.into(),
            label: label.into(),
            default,
            ..Default::default()
        }
    }

    fn ok(models: Vec<HarnessModel>) -> ModelCatalog {
        ModelCatalog {
            status: "ok".into(),
            models,
            ..Default::default()
        }
    }

    fn harness(adapter: &str, catalog: Option<ModelCatalog>) -> Harness {
        Harness {
            id: format!("{adapter}-id"),
            name: adapter.to_uppercase(),
            status: "ready".into(),
            adapter: Some(adapter.into()),
            runtime_id: Some("rt_1".into()),
            models: catalog,
            ..Default::default()
        }
    }

    fn runtime(capabilities: Value) -> Runtime {
        Runtime {
            id: "rt_1".into(),
            status: "online".into(),
            capabilities: capabilities.as_object().cloned().unwrap(),
            ..Default::default()
        }
    }

    #[test]
    fn safe_catalog_coerces_strings_aliases_and_duplicates() {
        let catalog = safe_catalog(
            Some(&json!({
                "status": "ok",
                "checkedAt": "2026-11-13T10:00:00Z",
                "models": [
                    "gpt-5",
                    {"slug": "o3", "displayName": "O3", "summary": "Reasoning", "default": true},
                    {"id": "gpt-5", "label": "dup"},
                    {"label": "no id"},
                    42,
                ],
            })),
            None,
        );
        assert_eq!(catalog.status, "ok");
        assert_eq!(catalog.checked_at.as_deref(), Some("2026-11-13T10:00:00Z"));
        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["gpt-5", "o3"]);
        assert_eq!(catalog.models[1].label, "O3");
        assert_eq!(catalog.models[1].description.as_deref(), Some("Reasoning"));
        assert!(catalog.models[1].default);

        let empty = safe_catalog(Some(&json!({"status": "ok", "models": []})), None);
        assert_eq!(empty.status, "unavailable");
        assert_eq!(
            empty.detail.as_deref(),
            Some("The harness returned no supported models.")
        );
        let missing = safe_catalog(None, None);
        assert_eq!(missing.status, "unavailable");
        assert_eq!(
            safe_catalog(Some(&json!({"status": "weird"})), None).status,
            "unavailable"
        );
    }

    #[test]
    fn the_harness_row_wins_while_it_has_models() {
        let harnesses = [harness(
            "codex",
            Some(ok(vec![model("gpt-5", "gpt-5", false)])),
        )];
        let runtimes = [runtime(json!({
            "harnesses": [{"adapter": "codex", "models": {"status": "ok", "models": ["o3", "o4"]}}],
        }))];
        let catalog = catalog_for_adapter(&harnesses, &runtimes, "codex");
        assert_eq!(catalog.models.len(), 1);
        assert_eq!(catalog.models[0].id, "gpt-5");
    }

    #[test]
    fn an_empty_harness_row_does_not_hide_a_runtime_report() {
        let harnesses = [harness("codex", Some(empty_catalog("not yet")))];
        let runtimes = [
            runtime(
                json!({"harnesses": [{"id": "codex", "models": {"status": "error", "models": []}}]}),
            ),
            runtime(
                json!({"harnesses": [{"adapter": "codex", "models": {"status": "ok", "models": ["o3"]}}]}),
            ),
        ];
        let catalog = catalog_for_adapter(&harnesses, &runtimes, "codex");
        assert_eq!(catalog.status, "ok");
        assert_eq!(catalog.models[0].id, "o3");
        // Without any runtime report the daemon's row stands, unavailable.
        let alone = catalog_for_adapter(&harnesses, &[], "codex");
        assert_eq!(alone.detail.as_deref(), Some("not yet"));
    }

    #[test]
    fn a_legacy_runtime_reports_its_flat_model_list() {
        let runtimes = [runtime(
            json!({"models": ["claude/opus", "claude/default", "codex/o3", 5]}),
        )];
        let catalog = catalog_for_adapter(&[], &runtimes, "claude");
        assert_eq!(catalog.status, "ok");
        let ids: Vec<&str> = catalog.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["opus"]);
        let none = catalog_for_adapter(&[], &[], "grok");
        assert_eq!(none.status, "unavailable");
        assert_eq!(
            none.detail.as_deref(),
            Some("No live model list has been reported for \"grok\".")
        );
        assert_eq!(
            catalog_for_adapter(&[], &[], " ").detail.as_deref(),
            Some("Choose a harness to see its models.")
        );
    }

    #[test]
    fn model_support_never_substitutes_a_removed_model() {
        let catalog = ok(vec![model("opus", "Opus", true)]);
        assert_eq!(model_support("claude", "", &catalog), ModelSupport::Unset);
        assert_eq!(model_support("", "opus", &catalog), ModelSupport::Unset);
        assert_eq!(
            model_support("claude", "default", &catalog),
            ModelSupport::Default
        );
        assert_eq!(
            model_support("claude", "OPUS", &catalog),
            ModelSupport::Supported
        );
        assert!(matches!(
            model_support("claude", "haiku", &catalog),
            ModelSupport::Unsupported(message) if message.contains("Choose one of: opus")
        ));
        assert!(matches!(
            model_support("claude", "haiku", &empty_catalog("x")),
            ModelSupport::Unknown(_)
        ));
        let stale = ModelCatalog {
            stale: true,
            ..catalog.clone()
        };
        assert!(matches!(
            model_support("claude", "haiku", &stale),
            ModelSupport::Unsupported(message) if message.contains("may be stale")
        ));
    }

    #[test]
    fn options_follow_the_web_picker() {
        let catalog = ok(vec![
            model("opus", "Opus", true),
            model("sonnet", "sonnet", false),
        ]);
        let labels = |value: &str, not_set: Option<&str>| -> Vec<String> {
            model_options("claude", &catalog, value, not_set)
                .into_iter()
                .map(|o| o.label)
                .collect()
        };
        assert_eq!(
            labels(
                "haiku",
                Some("Not set — auto-routing uses the harness default")
            ),
            [
                "Not set — auto-routing uses the harness default",
                "haiku (unsupported)",
                "Harness default — use the claude configured model",
                "Opus (opus) — reported default",
                "sonnet",
            ]
        );
        assert_eq!(labels("opus", None).len(), 3);
        assert_eq!(labels("", None)[0], "No model chosen");
        assert_eq!(model_short_label("claude", "claude/opus", &catalog), "Opus");
        assert_eq!(
            model_short_label("claude", "default", &catalog),
            "Harness default"
        );
    }

    #[test]
    fn status_lines_and_refresh_wording_follow_the_catalog_state() {
        let now = crate::present::parse_iso_seconds("2026-11-13T10:05:00Z").unwrap();
        let mut catalog = ok(vec![model("opus", "Opus", false)]);
        catalog.checked_at = Some("2026-11-13T10:00:00Z".into());
        let notes = status_notes("claude", &catalog, &ModelSupport::Supported, now);
        assert_eq!(
            notes,
            [(NoteTone::Dim, "Last checked 5m ago · 1 model".to_owned())]
        );
        assert_eq!(refresh_label(&catalog), "Refresh");

        catalog.stale = true;
        let notes = status_notes("claude", &catalog, &ModelSupport::Supported, now);
        assert_eq!(notes[0].0, NoteTone::Warn);
        assert!(notes[0].1.starts_with("Showing the last known list for claude; it may be stale. Last checked 5m ago · may be stale."));
        assert_eq!(refresh_label(&catalog), "Retry");

        let missing = empty_catalog("Codex could not be queried.");
        let support = model_support("codex", "o3", &missing);
        let notes = status_notes("codex", &missing, &support, now);
        assert_eq!(notes[0].0, NoteTone::Warn);
        assert_eq!(
            notes[1],
            (
                NoteTone::Error,
                "Model list unavailable. Codex could not be queried.".to_owned()
            )
        );
        assert_eq!(refresh_label(&missing), "Retry");
        assert!(status_notes("", &missing, &support, now).is_empty());
    }

    #[test]
    fn refresh_names_the_harness_and_its_runtime() {
        let harnesses = [harness("claude", None)];
        assert_eq!(
            refresh_payload(&harnesses, "claude"),
            json!({ "harnessId": "claude-id", "runtimeId": "rt_1" })
        );
        assert_eq!(refresh_payload(&harnesses, "nope"), json!({}));
    }
}
