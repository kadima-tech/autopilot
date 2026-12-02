//! A repeat report's investigation as the ticket views carry it. Port of
//! `investigationFromRow` in `apps/api/src/domain/repeat-report.ts`; finding
//! repeats and recording investigations stay there with the runs.

use autopilot_contracts::repeat_report::{investigation_is_open, investigation_state_label};
use serde_json::{json, Map, Value};

use crate::domain::discovery::{as_list, js_text, truthy_text};

/// The stored investigation with its label, or null when the ticket has none.
pub fn investigation_from_row(row: &Map<String, Value>) -> Value {
    if js_text(row.get("kind")).as_str() == "design" {
        return Value::Null;
    }
    let raw = row.get("investigation").map_or(Value::Null, crate::db::stored_json);
    let Some(raw) = raw.as_object() else { return Value::Null };
    let Some((status, label)) = raw.get("status").and_then(Value::as_str).and_then(|status| Some((status, investigation_state_label(status)?))) else {
        return Value::Null;
    };
    json!({
        "status": status,
        "earlier": as_list(raw.get("earlier")),
        "whyEarlierFixesDidNotHold": js_text(raw.get("whyEarlierFixesDidNotHold")),
        "evidence": as_list(raw.get("evidence")),
        "missingAccess": truthy_text(raw.get("missingAccess")),
        "workstreamId": truthy_text(raw.get("workstreamId")),
        "updatedAt": js_text(raw.get("updatedAt")),
        "label": label,
        "open": investigation_is_open(status),
    })
}
