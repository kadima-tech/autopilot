//! A project that never saved a workflow reads the default; a saved one lists only its own nodes.

use crate::api::{encode, ApiClient, ApiError, ApiResult};
pub use autopilot_contracts::project_workflow::{
    default_project_workflow, ProjectWorkflow, ProjectWorkflowNode, ProjectWorkflowSource, ProjectWorkflowView,
};
use serde_json::json;

fn path(project_id: &str) -> String {
    format!("/api/projects/{}/workflow", encode(project_id))
}

impl ApiClient {
    pub fn project_workflow(&self, project_id: &str) -> ApiResult<ProjectWorkflowView> {
        self.get_json(&path(project_id))
    }

    pub fn save_project_workflow(&self, project_id: &str, workflow: &ProjectWorkflow) -> ApiResult<ProjectWorkflowView> {
        let body = json!({ "workflow": workflow });
        let answer = self.send_json("PUT", &path(project_id), body)?;
        serde_json::from_value(answer).map_err(|error| ApiError::Decode(error.to_string()))
    }
}
