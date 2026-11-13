//! The New design dialog, a port of the former workbench `NewDesignDialog`:
//! its wording, the starting project, and the `projectTask.create` payload
//! that records a feature ticket with Needs design, which creates the design
//! ticket the Design screen then opens.

use crate::api::Project;
use crate::design::ProjectTask;
use crate::present::plural;
use serde_json::{json, Value};

pub const TITLE: &str = "New design";
pub const INTRO: &str = "Start with the idea. Your design agent will work out the brief with you, draw the number of visual designs you ask for, and hand the direction you choose to engineering.";
pub const TITLE_PLACEHOLDER: &str = "A clearer checkout experience";
pub const OBJECTIVE_LABEL: &str = "What would you like to design?";
pub const OBJECTIVE_PLACEHOLDER: &str =
    "Describe the problem, who it affects, and what you want to improve. Rough notes are fine.";
pub const ROUTE_LABEL: &str = "Entry route (optional)";
pub const ROUTE_PLACEHOLDER: &str = "/projects";
pub const SCREENS_LABEL: &str = "Screens in scope (optional)";
pub const SCREENS_PLACEHOLDER: &str = "Design studio -> / [Design]\nempty board -> /board";
pub const SCREENS_HINT: &str = "Name the existing screens this feature touches or sits between. Use \"name > /route [Click]\" when a screen is reached by clicking rather than a URL. The design pass screenshots them at the current merged commit and inventories the components, tokens and conventions they use. If they cannot be captured, the artifact says what is missing and stays provisional.";
pub const LANDING_HINT: &str = "You’ll land in the Design studio. Use Start discovery there when you’re ready; the agent asks questions in the conversation.";
pub const REQUIRED: &str = "Choose a project and give the design a title.";
pub const FAILED: &str = "Could not create the design.";
pub const SUBMIT: &str = "Create design";
pub const COUNT_LABEL: &str = "Designs in the first pass";
pub const COUNT_HINT: &str = "One or more directions. Four is the default recommendation, not a rule; you can change the count before the next iteration without restarting the session. The requested and produced counts stay visible.";
pub const DEFAULT_COUNT: i64 = 4;

/// The count choices shared by the New design and Next request dialogs.
pub fn count_choices() -> Vec<String> {
    (1..=8)
        .map(|count| format!("{count} direction{}", plural(count)))
        .collect()
}
pub const EMPTY_TITLE: &str = "Give the idea room to take shape.";
pub const EMPTY_BODY: &str = "Talk the brief through with the design agent, compare the directions you asked for in the canvas, then keep one and build its clickable prototype.";
pub const EMPTY_ACTION: &str = "Create a design";

/// The project tab's project, or the first project under All Work.
pub fn default_project(projects: &[Project], scope: Option<&str>) -> String {
    scope
        .map(str::to_owned)
        .or_else(|| projects.first().map(|p| p.id.clone()))
        .unwrap_or_default()
}

/// Screens in scope: one per line or comma, blanks dropped.
pub fn screens(text: &str) -> Vec<String> {
    text.split(['\n', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `projectTask.create` with Needs design, or the web's refusal.
pub fn payload(
    project_id: &str,
    title: &str,
    objective: &str,
    route: &str,
    screens_text: &str,
    count: i64,
) -> Result<Value, &'static str> {
    if title.trim().is_empty() || project_id.is_empty() {
        return Err(REQUIRED);
    }
    let mut payload = json!({
        "projectId": project_id,
        "title": title.trim(),
        "objective": objective,
        "needsDesign": true,
        "designMode": "html-prototype",
        "designCount": count.clamp(1, 8),
    });
    let list = screens(screens_text);
    if !route.trim().is_empty() || !list.is_empty() {
        payload["designContext"] = json!({
            "route": route.trim(),
            "screens": list,
            "components": [],
            "patterns": [],
            "evidence": "",
        });
    }
    Ok(payload)
}

/// The design ticket made for the feature ticket `projectTask.create` returned.
pub fn created_design<'a>(
    tasks: &'a [ProjectTask],
    result: Option<&Value>,
) -> Option<&'a ProjectTask> {
    let feature = result?.get("taskId")?.as_str()?;
    tasks
        .iter()
        .find(|task| task.kind == "design" && task.design_for_task_id.as_deref() == Some(feature))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_on_the_project_tab() {
        let projects = vec![
            Project {
                id: "p1".into(),
                ..Default::default()
            },
            Project {
                id: "p2".into(),
                ..Default::default()
            },
        ];
        assert_eq!(default_project(&projects, Some("p2")), "p2");
        assert_eq!(default_project(&projects, None), "p1");
        assert_eq!(default_project(&[], None), "");
    }

    #[test]
    fn payload_matches_the_web() {
        assert_eq!(
            payload("p1", "  ", "", "", "", DEFAULT_COUNT),
            Err(REQUIRED)
        );
        assert_eq!(
            payload("", "Checkout", "", "", "", DEFAULT_COUNT),
            Err(REQUIRED)
        );
        assert_eq!(
            payload("p1", " Checkout ", "Rough notes\n", "", "", 2).unwrap(),
            json!({
                "projectId": "p1",
                "title": "Checkout",
                "objective": "Rough notes\n",
                "needsDesign": true,
                "designMode": "html-prototype",
                "designCount": 2,
            })
        );
        let with_context = payload(
            "p1",
            "Checkout",
            "",
            " /cart ",
            "Cart -> /cart, Pay -> /pay\n\nDone",
            DEFAULT_COUNT,
        )
        .unwrap();
        assert_eq!(
            with_context["designContext"],
            json!({
                "route": "/cart",
                "screens": ["Cart -> /cart", "Pay -> /pay", "Done"],
                "components": [],
                "patterns": [],
                "evidence": "",
            })
        );
    }

    #[test]
    fn finds_the_design_ticket_for_the_new_feature() {
        let design = ProjectTask {
            id: "d1".into(),
            kind: "design".into(),
            design_for_task_id: Some("t1".into()),
            ..Default::default()
        };
        let feature = ProjectTask {
            id: "t1".into(),
            kind: "feature".into(),
            ..Default::default()
        };
        let tasks = vec![feature, design];
        let result = json!({ "taskId": "t1" });
        assert_eq!(
            created_design(&tasks, Some(&result)).map(|t| t.id.as_str()),
            Some("d1")
        );
        assert!(created_design(&tasks, Some(&json!({ "taskId": "t2" }))).is_none());
        assert!(created_design(&tasks, None).is_none());
    }
}
