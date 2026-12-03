//! A ticket's discovery as its views carry it. Port of `discoveryViewFromRow`
//! in `apps/api/src/domain/discovery.ts`, and the answer to a choice of
//! approach (`discoveryChoiceAnswer`); recording and deciding a discovery
//! stay there with the runs that do it.

use autopilot_contracts::discovery::{
    discovery_choice_brief, discovery_choice_line, discovery_option_card, discovery_state_label, DiscoveryOption, DISCOVERY_OPEN_STATUSES, DISCOVERY_OPTION_SIZES,
    REPRODUCTION_HOWS,
};
use autopilot_contracts::js;
use serde_json::{json, Map, Value};

/// `String(value ?? "")`.
pub fn js_text(value: Option<&Value>) -> String {
    js::to_string(value).unwrap_or_default()
}

/// `value ? String(value) : null`.
pub fn truthy_text(value: Option<&Value>) -> Option<String> {
    js::truthy(value).then(|| js_text(value))
}

/// Each item as `String(item)`; anything but an array is empty.
pub fn as_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().map(|item| js::to_string(Some(item)).unwrap_or_else(|| "null".to_string())).collect(),
        _ => Vec::new(),
    }
}

/// A JSON column as `asJson` reads it: JSON text is parsed, `null` when it is not JSON.
fn as_json(value: Option<&Value>) -> Value {
    value.map_or(Value::Null, crate::db::stored_json)
}

/// A value `typeof … === "object"` accepts (arrays included), read by key.
fn object(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| value.is_object() || value.is_array())
}

fn as_reproduction(value: Option<&Value>) -> Value {
    let Some(raw) = object(value) else { return Value::Null };
    let Some(how) = raw.get("how").and_then(Value::as_str).filter(|how| REPRODUCTION_HOWS.contains(how)) else { return Value::Null };
    json!({
        "how": how,
        "target": truthy_text(raw.get("target")),
        "command": js_text(raw.get("command")),
        "before": js_text(raw.get("before")),
        "after": js::to_string(raw.get("after")),
        "provedAt": truthy_text(raw.get("provedAt")),
    })
}

fn as_packages(value: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .map(|item| {
            let mut package = Map::new();
            package.insert("title".into(), json!(js_text(item.get("title"))));
            package.insert("risk".into(), json!(js_text(item.get("risk"))));
            for key in ["repoId", "repoName"] {
                if let Some(text) = truthy_text(item.get(key)) {
                    package.insert(key.into(), json!(text));
                }
            }
            Value::Object(package)
        })
        .collect()
}

fn as_options(value: Option<&Value>) -> Vec<DiscoveryOption> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    items
        .iter()
        .map(|item| DiscoveryOption {
            title: js_text(item.get("title")),
            changes: js_text(item.get("changes")),
            manual_steps: as_list(item.get("manualSteps")),
            repositories: as_list(item.get("repositories")),
            size: item.get("size").and_then(Value::as_str).filter(|size| DISCOVERY_OPTION_SIZES.contains(size)).unwrap_or("medium").to_string(),
            risk: js_text(item.get("risk")),
            violates: as_list(item.get("violates")),
        })
        .collect()
}

fn as_decision(value: Option<&Value>) -> Value {
    let Some(raw) = object(value) else { return Value::Null };
    json!({
        "kind": if raw.get("kind").and_then(Value::as_str) == Some("split") { "split" } else { "accept_risk" },
        "decidedBy": js_text(raw.get("decidedBy")),
        "decidedAt": js_text(raw.get("decidedAt")),
        "accepted": as_list(raw.get("accepted")),
        "packages": as_packages(raw.get("packages")),
        "createdTaskIds": as_list(raw.get("createdTaskIds")),
    })
}

/// The stored discovery on a ticket row with its option cards and choice in
/// words, or null when the ticket has none or is a design ticket.
pub fn discovery_view_from_row(row: &Map<String, Value>) -> Value {
    if js_text(row.get("kind")).as_str() == "design" {
        return Value::Null;
    }
    let raw = as_json(row.get("discovery"));
    let Some(raw) = raw.as_object() else { return Value::Null };
    let Some((status, label)) = raw.get("status").and_then(Value::as_str).and_then(|status| Some((status, discovery_state_label(status)?))) else {
        return Value::Null;
    };
    let options = as_options(raw.get("options"));
    let choice = object(raw.get("choice")).map(|choice| {
        let option = choice.get("option").and_then(Value::as_f64);
        (option, js_text(choice.get("title")), js_text(choice.get("text")), js_text(choice.get("decidedBy")), js_text(choice.get("decidedAt")))
    });
    let recommendation = raw.get("recommendation").and_then(Value::as_str).filter(|value| ["proceed", "split", "options"].contains(value));
    json!({
        "status": status,
        "inspected": as_list(raw.get("inspected")),
        "couldNotInspect": as_list(raw.get("couldNotInspect")),
        "risks": as_list(raw.get("risks")),
        "summary": js_text(raw.get("summary")),
        "recommendation": recommendation,
        "missingAccess": truthy_text(raw.get("missingAccess")),
        "asked": as_list(raw.get("asked")),
        "unrequestable": truthy_text(raw.get("unrequestable")),
        "packages": as_packages(raw.get("packages")),
        "bug": raw.get("bug") == Some(&Value::Bool(true)),
        "reproduction": as_reproduction(raw.get("reproduction")),
        "decision": as_decision(raw.get("decision")),
        "options": options,
        "constraints": as_list(raw.get("constraints")),
        "choice": choice.as_ref().map(|(option, title, text, by, at)| json!({
            "option": option.map(js::number_value),
            "title": title,
            "text": text,
            "decidedBy": by,
            "decidedAt": at,
        })),
        "workstreamId": truthy_text(raw.get("workstreamId")),
        "updatedAt": js_text(raw.get("updatedAt")),
        "failed": raw.get("failed") == Some(&Value::Bool(true)),
        "label": label,
        "open": DISCOVERY_OPEN_STATUSES.contains(&status),
        "optionCards": options.iter().enumerate().map(|(index, option)| discovery_option_card(option, index)).collect::<Vec<_>>(),
        "choiceLine": choice.as_ref().map(|(option, title, text, ..)| discovery_choice_line(option.map(js::number).as_deref(), title, text)),
    })
}

/// What the agent is told once the user chose (`discoveryChoiceAnswer`), or
/// `None` when the ticket's discovery holds no choice.
pub fn discovery_choice_brief_from_row(row: &Map<String, Value>) -> Option<String> {
    if discovery_view_from_row(row).is_null() {
        return None;
    }
    let raw = as_json(row.get("discovery"));
    let choice = object(raw.get("choice"))?;
    let option = choice.get("option").and_then(Value::as_f64);
    Some(discovery_choice_brief(&as_options(raw.get("options")), &as_list(raw.get("constraints")), option, &js_text(choice.get("text"))))
}
