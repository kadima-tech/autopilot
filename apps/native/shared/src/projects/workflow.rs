//! A project's workflow as the app reads and saves it. A project that never
//! saved one reads the default. A saved workflow lists only its own nodes.
//! The document is `autopilot_contracts::project_workflow`.

use crate::api::{encode, ApiClient, ApiError, ApiResult};
pub use autopilot_contracts::project_workflow::{
    default_project_workflow, ProjectWorkflow, ProjectWorkflowNode, ProjectWorkflowSource,
    ProjectWorkflowView,
};
use serde_json::json;

fn path(project_id: &str) -> String {
    format!("/api/projects/{}/workflow", encode(project_id))
}

impl ApiClient {
    /// `GET /api/projects/:id/workflow`: the saved workflow, or the default.
    pub fn project_workflow(&self, project_id: &str) -> ApiResult<ProjectWorkflowView> {
        self.get_json(&path(project_id))
    }

    /// `PUT /api/projects/:id/workflow`. A workflow with two Project Leads, or a
    /// link to a node it does not list, is refused with the control plane's message.
    pub fn save_project_workflow(
        &self,
        project_id: &str,
        workflow: &ProjectWorkflow,
    ) -> ApiResult<ProjectWorkflowView> {
        let body = json!({ "workflow": workflow });
        let answer = self.send_json("PUT", &path(project_id), body)?;
        serde_json::from_value(answer).map_err(|error| ApiError::Decode(error.to_string()))
    }
}
