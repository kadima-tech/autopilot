//! What each built-in view saves in the window's state file, under its view
//! id in [`ViewState::views`], and the reading of a state file written before
//! views owned their state.

use crate::planning::board::BoardFilters;
use crate::surface::{ViewId, ViewState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EngineeringState {
    pub workstream_id: Option<String>,
    /// The detail tab, by key (`activity`, `task`, `changes`, `memory`, `verify`).
    pub tab: Option<String>,
    /// Sidebar groups the user opened or closed, by key (`ready`,
    /// `archived`…). Missing keys use the default.
    pub groups: BTreeMap<String, bool>,
    /// The branch CI inspector is open beside the detail.
    pub ci_open: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlanningState {
    /// The PM or breakout conversation last open, per project id.
    pub conversations: BTreeMap<String, String>,
    pub tab: Option<String>,
    /// The active-work panel was hidden.
    pub context_hidden: bool,
    /// The board's search, reveal toggles, scope and "who you are".
    pub board: BoardFilters,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesignState {
    pub task_id: Option<String>,
    pub tab: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectsState {
    /// The project page open; `None` is the cross-project home.
    pub detail_id: Option<String>,
    pub tab: Option<String>,
    /// The cross-project home on show: the Head of Product or the portfolio.
    pub home: Option<String>,
}

/// The flat state file from before views owned their state.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Legacy {
    workstream_id: Option<String>,
    tab: Option<String>,
    groups: BTreeMap<String, bool>,
    planning_conversations: BTreeMap<String, String>,
    design_task_id: Option<String>,
    project_detail_id: Option<String>,
    project_tab: Option<String>,
    planning_tab: Option<String>,
    design_tab: Option<String>,
    planning_context_hidden: bool,
    planning_board: BoardFilters,
}

/// A state file's text as the current [`ViewState`]. A file that has no
/// `views` yet is the flat one, whose per-screen fields move under the
/// built-in view ids so an upgrade keeps the user's place.
pub fn parse(text: &str) -> Option<ViewState> {
    let value: Value = serde_json::from_str(text).ok()?;
    let mut state: ViewState = serde_json::from_value(value.clone()).ok()?;
    if value.get("views").is_some() {
        return Some(state);
    }
    let legacy: Legacy = serde_json::from_value(value).ok()?;
    let mut put = |id: &str, view: Value| {
        state.views.insert(id.to_owned(), view);
    };
    put(
        ViewId::ENGINEERING,
        serde_json::to_value(EngineeringState {
            workstream_id: legacy.workstream_id,
            tab: legacy.tab,
            groups: legacy.groups,
            ci_open: false,
        })
        .ok()?,
    );
    put(
        ViewId::PLANNING,
        serde_json::to_value(PlanningState {
            conversations: legacy.planning_conversations,
            tab: legacy.planning_tab,
            context_hidden: legacy.planning_context_hidden,
            board: legacy.planning_board,
        })
        .ok()?,
    );
    put(
        ViewId::DESIGN,
        serde_json::to_value(DesignState {
            task_id: legacy.design_task_id,
            tab: legacy.design_tab,
        })
        .ok()?,
    );
    put(
        ViewId::PROJECTS,
        serde_json::to_value(ProjectsState {
            detail_id: legacy.project_detail_id,
            tab: legacy.project_tab,
            // The portfolio was the only home then.
            home: Some(crate::projects::sections::Home::Portfolio.key().to_owned()),
        })
        .ok()?,
    );
    Some(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_state_file_keeps_the_users_place_in_every_view() {
        let state = parse(
            r#"{
              "workstreamId": "ws_1", "tab": "changes", "projectId": "proj_1",
              "openProjects": ["proj_2", "proj_1"], "groups": { "archived": true },
              "screen": "planning",
              "planningConversations": { "proj_1": "conv_1" },
              "designTaskId": "task_1", "projectDetailId": "proj_1", "projectTab": "harnesses",
              "planningTab": "board", "designTab": "options", "planningContextHidden": true,
              "planningBoard": { "query": "checkout" }
            }"#,
        )
        .expect("state");
        assert_eq!(state.project_id.as_deref(), Some("proj_1"));
        assert_eq!(state.open_projects, ["proj_2", "proj_1"]);
        assert_eq!(state.screen, Some(ViewId::new(ViewId::PLANNING)));

        let engineering: EngineeringState = state.view(ViewId::ENGINEERING);
        assert_eq!(engineering.workstream_id.as_deref(), Some("ws_1"));
        assert_eq!(engineering.tab.as_deref(), Some("changes"));
        assert_eq!(engineering.groups.get("archived"), Some(&true));

        let planning: PlanningState = state.view(ViewId::PLANNING);
        assert_eq!(
            planning.conversations.get("proj_1").map(String::as_str),
            Some("conv_1")
        );
        assert_eq!(planning.tab.as_deref(), Some("board"));
        assert!(planning.context_hidden);
        assert_eq!(planning.board.query, "checkout");

        let design: DesignState = state.view(ViewId::DESIGN);
        assert_eq!(design.task_id.as_deref(), Some("task_1"));
        assert_eq!(design.tab.as_deref(), Some("options"));

        let projects: ProjectsState = state.view(ViewId::PROJECTS);
        assert_eq!(projects.detail_id.as_deref(), Some("proj_1"));
        assert_eq!(projects.tab.as_deref(), Some("harnesses"));
    }

    #[test]
    fn a_current_state_file_is_read_as_written() {
        let state = parse(
            r#"{ "screen": "design", "workstreamId": "ignored",
                 "views": { "design": { "taskId": "task_2" } } }"#,
        )
        .expect("state");
        assert_eq!(state.views.len(), 1);
        let design: DesignState = state.view(ViewId::DESIGN);
        assert_eq!(design.task_id.as_deref(), Some("task_2"));
        let engineering: EngineeringState = state.view(ViewId::ENGINEERING);
        assert_eq!(engineering, EngineeringState::default());
    }

    #[test]
    fn a_state_file_from_before_open_tabs_restores_none() {
        let state = parse(r#"{"projectId":"proj_1","screen":"engineering"}"#).expect("state");
        assert_eq!(state.project_id.as_deref(), Some("proj_1"));
        assert!(state.open_projects.is_empty());
    }

    #[test]
    fn a_view_whose_saved_state_is_unreadable_starts_fresh() {
        let state = parse(r#"{ "views": { "design": "nonsense" } }"#).expect("state");
        let design: DesignState = state.view(ViewId::DESIGN);
        assert_eq!(design, DesignState::default());
    }
}
