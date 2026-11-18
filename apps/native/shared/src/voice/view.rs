//! What the window is showing, as the voice agent is told with each command
//! (`VoiceView` in the server contract), and how a reply's tier is worded.

use crate::surface::ViewId;
use crate::view_state::{DesignState, EngineeringState, PlanningState, ProjectsState};
use autopilot_contracts::views::{InstallJevView, JevKeySource};
use autopilot_contracts::voice::{VoiceVia, VoiceView};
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

/// The popover's line under a reply: how long it took and what answered.
pub fn answered_label(via: VoiceVia) -> String {
    let by = match via.tier {
        0 => "instant",
        1 => "Jev",
        _ => "agent",
    };
    format!("Answered in {:.1} s · {by}", via.ms as f64 / 1000.)
}

/// Settings › Voice: whether commands can be answered through Jev, and from which key.
pub fn jev_key_line(jev: &InstallJevView) -> &'static str {
    match (jev.configured, jev.source) {
        (true, Some(JevKeySource::Environment)) => "Configured from JEV_API_KEY on the control plane. A key saved here replaces it.",
        (true, _) => "Configured with the key saved here.",
        (false, _) => "Not configured. Exact commands are still answered at once; everything else goes to the voice agent, which takes longer.",
    }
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
            Some(&json!({ "conversations": { "proj_1": "pconv_1", "proj_2": "pconv_2" }, "tab": "board" })),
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
        let projects = current("projects", None, Some(&json!({ "detailId": "proj_2", "tab": "" })));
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
            serde_json::to_value(current("acme.calendar", Some("proj_1"), Some(&json!({ "tab": "week" })))).unwrap(),
            json!({ "screen": "acme.calendar", "projectId": "proj_1" })
        );
        assert_eq!(
            serde_json::to_value(current("planning", Some("proj_1"), Some(&json!("odd")))).unwrap(),
            json!({ "screen": "planning", "projectId": "proj_1" })
        );
    }

    #[test]
    fn the_jev_line_says_where_the_key_comes_from() {
        let read = |value: Value| serde_json::from_value::<InstallJevView>(value).unwrap();
        assert!(jev_key_line(&read(json!({ "configured": true, "source": "install" }))).starts_with("Configured with the key saved here"));
        assert!(jev_key_line(&read(json!({ "configured": true, "source": "environment" }))).contains("JEV_API_KEY"));
        assert!(jev_key_line(&read(json!({ "configured": false, "source": null }))).starts_with("Not configured"));
    }

    #[test]
    fn the_answer_line_names_the_tier_and_the_time() {
        assert_eq!(answered_label(VoiceVia { tier: 0, ms: 412 }), "Answered in 0.4 s · instant");
        assert_eq!(answered_label(VoiceVia { tier: 1, ms: 1_260 }), "Answered in 1.3 s · Jev");
        assert_eq!(answered_label(VoiceVia { tier: 2, ms: 14_000 }), "Answered in 14.0 s · agent");
    }
}
