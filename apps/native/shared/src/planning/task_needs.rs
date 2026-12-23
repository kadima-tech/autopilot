use crate::api::{encode, ApiClient, ApiResult};
pub use autopilot_contracts::needs::TicketNeeds;
use autopilot_contracts::needs::{parse_needs, Condition, Need};
use serde::Deserialize;
use serde_json::{json, Value};

pub const TITLE: &str = "Runs on";
pub const EDIT_LABEL: &str = "What the computer must have, separated by commas";
pub const EDIT_HINT: &str = "For example: macos, xcode>=16. Leave it empty for any computer.";
pub const SAVE_FAILED: &str = "Could not save what this ticket needs.";

/// The needs, one line each with where they come from.
pub fn lines(ticket: &TicketNeeds) -> Vec<String> {
    if ticket.needs.is_empty() {
        return vec!["Any of your computers.".to_owned()];
    }
    ticket.needs.iter().map(Need::line).collect()
}

/// The list as a person edits it.
pub fn draft(ticket: &TicketNeeds) -> String {
    let short = |need: &Need| need.condition().map_or_else(|| need.need.clone(), |condition| condition.short());
    ticket.needs.iter().map(short).collect::<Vec<_>>().join(", ")
}

pub fn payload(task_id: &str, draft: &str) -> Result<Value, String> {
    let needs: Vec<String> = parse_needs([draft])?.iter().map(Condition::to_string).collect();
    Ok(json!({ "taskId": task_id, "needs": needs }))
}

/// Goes back to working the needs out.
pub fn automatic_payload(task_id: &str) -> Value {
    json!({ "taskId": task_id, "needs": null })
}

impl ApiClient {
    pub fn project_task_needs(&self, id: &str) -> ApiResult<TicketNeeds> {
        #[derive(Deserialize)]
        struct Body {
            needs: TicketNeeds,
        }
        self.get_json::<Body>(&format!("/api/project-tasks/{}/needs", encode(id))).map(|body| body.needs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(needs: Value) -> TicketNeeds {
        serde_json::from_value(json!({ "edited": false, "needs": needs })).unwrap()
    }

    #[test]
    fn needs_read_as_lines_with_their_source() {
        assert_eq!(lines(&ticket(json!([]))), ["Any of your computers."]);
        let needs = ticket(json!([
            { "need": "os=macos", "strength": "must", "origin": "ticket", "because": null },
            { "need": "toolchain.xcode", "strength": "guess", "origin": "detected", "because": "found ios/App.xcodeproj" }
        ]));
        assert_eq!(lines(&needs), ["macOS (on the ticket)", "Xcode (guessed: found ios/App.xcodeproj)"]);
        assert_eq!(draft(&needs), "macos, xcode");
    }

    #[test]
    fn an_edited_list_is_sent_whole_and_an_empty_one_means_any_computer() {
        assert_eq!(payload("t1", "macos, xcode>=16"), Ok(json!({ "taskId": "t1", "needs": ["os=macos", "toolchain.xcode>=16"] })));
        assert_eq!(payload("t1", "  "), Ok(json!({ "taskId": "t1", "needs": [] })));
        assert!(payload("t1", "a fast Mac").unwrap_err().contains("is not a need"));
        assert_eq!(automatic_payload("t1"), json!({ "taskId": "t1", "needs": null }));
    }
}
