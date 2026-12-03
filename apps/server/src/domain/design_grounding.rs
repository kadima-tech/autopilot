//! A design review's current-product grounding pack as a design turn's lease
//! reads it. Port of `normalizeDesignGrounding` and `deliverDesignGrounding`
//! in `apps/api/src/domain/design-grounding.ts`. Collecting a pack (the
//! repository inventory and the screenshots) stays there.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use autopilot_contracts::design_review::DesignGrounding;
use autopilot_contracts::schema::Contract;
use serde_json::Value;
use sqlx::PgPool;

use crate::domain::attachments::attachment_payloads;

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
