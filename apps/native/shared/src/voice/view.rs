//! What the window is showing, as the voice agent is told with each command
//! (`VoiceView` in the server contract), and how a reply's tier is worded.

use crate::surface::ViewId;
use crate::view_state::{DesignState, EngineeringState, PlanningState, ProjectsState};
use autopilot_contracts::voice::{VoiceRoute, VoiceVia, VoiceView};
use serde::de::DeserializeOwned;
use serde_json::Value;

fn read<T: DeserializeOwned + Default>(state: Option<&Value>) -> T {
    state
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

/// The view on show (`screen`), the selected project tab, and what that
/// view has open, read from the state it saves. A view this does not know
/// is named and nothing more.
pub fn current(screen: &str, project_id: Option<&str>, state: Option<&Value>) -> VoiceView {
    let mut view = VoiceView {
        screen: screen.to_owned(),
        project_id: project_id.map(str::to_owned),
        ..VoiceView::default()
    };
    match screen {
        ViewId::ENGINEERING => {
            let open: EngineeringState = read(state);
            view.workstream_id = open.workstream_id;
            view.tab = open.tab;
        }
        ViewId::PLANNING => {
            let open: PlanningState = read(state);
            view.conversation_id = project_id.and_then(|id| open.conversations.get(id).cloned());
            view.tab = open.tab;
        }
        ViewId::DESIGN => {
            let open: DesignState = read(state);
            view.task_id = open.task_id;
            view.tab = open.tab;
        }
        ViewId::PROJECTS => {
            let open: ProjectsState = read(state);
            view.project_id = open.detail_id.or(view.project_id);
            view.tab = open.tab;
        }
        _ => {}
    }
    view.tab = view.tab.filter(|tab| !tab.is_empty());
    view
}

/// Why a command went to the agent, as the popover puts it in brackets.
/// `None` for a reason this build does not know.
pub fn route_note(route: &VoiceRoute) -> Option<String> {
    let (reason, detail) = route.reason.split_once(':').unwrap_or((&route.reason, ""));
    let detail = detail.replace('_', " ");
    Some(match reason {
        "no_key" => "no Jev key is set".into(),
        "jev_failed" if matches!(detail.as_str(), "timeout" | "unreachable") => {
            format!("Jev could not be reached: {detail}")
        }
        "jev_failed" if detail.is_empty() => "Jev failed".into(),
        "jev_failed" => format!("Jev failed: {detail}"),
        "jev_escalated" => "Jev found no fast answer".into(),
        "low_confidence" => match route.confidence {
            Some(confidence) => format!("Jev was not confident: {confidence:.2}"),
            None => "Jev was not confident".into(),
        },
        "system_notice" => "a notice from the app".into(),
        "no_fast_match" => "no fast answer fits".into(),
        _ => return None,
    })
}

fn with_note(line: String, route: Option<&VoiceRoute>) -> String {
    match route.and_then(route_note) {
        Some(note) => format!("{line} ({note})"),
        None => line,
    }
}

/// The popover's state sentence while the agent works: "Thinking…", and why
/// the command went to it once the server has said.
pub fn thinking_label(route: Option<&VoiceRoute>) -> String {
    with_note("Thinking…".into(), route)
}

/// The popover's line under a reply: how long it took, what answered and,
/// for the agent, why the command went to it.
pub fn answered_label(via: &VoiceVia) -> String {
    let by = match via.tier {
        0 => "instant",
        1 => "Jev",
        _ => "agent",
    };
    with_note(
        format!("Answered in {:.1} s · {by}", via.ms as f64 / 1000.),
        via.route().as_ref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn each_built_in_view_reports_what_it_has_open() {
        let engineering = current(
            "engineering",
            Some("proj_1"),
            Some(&json!({ "workstreamId": "ws_1", "tab": "changes", "groups": {} })),
        );
        assert_eq!(
            serde_json::to_value(&engineering).unwrap(),
            json!({ "screen": "engineering", "projectId": "proj_1", "workstreamId": "ws_1", "tab": "changes" })
        );
        let planning = current(
            "planning",
            Some("proj_1"),
            Some(
                &json!({ "conversations": { "proj_1": "pconv_1", "proj_2": "pconv_2" }, "tab": "board" }),
            ),
        );
        assert_eq!(
            serde_json::to_value(&planning).unwrap(),
            json!({ "screen": "planning", "projectId": "proj_1", "tab": "board", "conversationId": "pconv_1" })
        );
        let design = current("design", None, Some(&json!({ "taskId": "ptask_1" })));
        assert_eq!(
            serde_json::to_value(&design).unwrap(),
            json!({ "screen": "design", "taskId": "ptask_1" })
        );
        let projects = current(
            "projects",
            None,
            Some(&json!({ "detailId": "proj_2", "tab": "" })),
        );
        assert_eq!(
            serde_json::to_value(&projects).unwrap(),
            json!({ "screen": "projects", "projectId": "proj_2" })
        );
    }

    #[test]
    fn a_view_with_no_state_or_of_another_plugin_is_only_named() {
        assert_eq!(
            serde_json::to_value(current("engineering", None, None)).unwrap(),
            json!({ "screen": "engineering" })
        );
        assert_eq!(
            serde_json::to_value(current(
                "acme.calendar",
                Some("proj_1"),
                Some(&json!({ "tab": "week" }))
            ))
            .unwrap(),
            json!({ "screen": "acme.calendar", "projectId": "proj_1" })
        );
        assert_eq!(
            serde_json::to_value(current("planning", Some("proj_1"), Some(&json!("odd")))).unwrap(),
            json!({ "screen": "planning", "projectId": "proj_1" })
        );
    }

    #[test]
    fn the_answer_line_names_the_tier_and_the_time() {
        let via = |tier, ms| VoiceVia {
            tier,
            ms,
            ..VoiceVia::default()
        };
        assert_eq!(answered_label(&via(0, 412)), "Answered in 0.4 s · instant");
        assert_eq!(answered_label(&via(1, 1_260)), "Answered in 1.3 s · Jev");
        assert_eq!(
            answered_label(&via(2, 14_000)),
            "Answered in 14.0 s · agent"
        );
        let slow = VoiceVia {
            reason: Some("low_confidence".into()),
            confidence: Some(0.42),
            threshold: Some(0.6),
            ..via(2, 14_000)
        };
        assert_eq!(
            answered_label(&slow),
            "Answered in 14.0 s · agent (Jev was not confident: 0.42)"
        );
    }

    #[test]
    fn the_thinking_line_says_why_the_command_went_to_the_agent() {
        let route = |reason: &str, confidence| VoiceRoute {
            reason: reason.into(),
            confidence,
            threshold: None,
        };
        assert_eq!(thinking_label(None), "Thinking…");
        for (reason, confidence, line) in [
            (
                "low_confidence",
                Some(0.42),
                "Thinking… (Jev was not confident: 0.42)",
            ),
            ("low_confidence", None, "Thinking… (Jev was not confident)"),
            (
                "jev_failed:timeout",
                None,
                "Thinking… (Jev could not be reached: timeout)",
            ),
            (
                "jev_failed:unreachable",
                None,
                "Thinking… (Jev could not be reached: unreachable)",
            ),
            (
                "jev_failed:invalid_key",
                None,
                "Thinking… (Jev failed: invalid key)",
            ),
            ("jev_failed", None, "Thinking… (Jev failed)"),
            (
                "jev_escalated",
                None,
                "Thinking… (Jev found no fast answer)",
            ),
            ("no_fast_match", None, "Thinking… (no fast answer fits)"),
            ("no_key", None, "Thinking… (no Jev key is set)"),
            ("system_notice", None, "Thinking… (a notice from the app)"),
            ("a_later_reason", None, "Thinking…"),
        ] {
            assert_eq!(
                thinking_label(Some(&route(reason, confidence))),
                line,
                "{reason}"
            );
        }
        for reason in autopilot_contracts::voice::VOICE_ROUTE_REASONS {
            assert!(
                route_note(&route(reason, None)).is_some(),
                "{reason} has words"
            );
        }
    }
}
