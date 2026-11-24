//! A project's workflow as the app reads and saves it: the nodes the Project
//! view's sub-views come from, Planning (the Project Lead) always among them.
//! The document and its rule are `autopilot_contracts::project_workflow`.

use crate::api::{encode, ApiClient, ApiError, ApiResult};
pub use autopilot_contracts::project_workflow::{
    default_project_workflow, ProjectWorkflow, ProjectWorkflowNode, ProjectWorkflowSource, ProjectWorkflowView,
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

    /// `PUT /api/projects/:id/workflow`. A workflow without exactly one
    /// Project Lead is refused with the control plane's message.
    pub fn save_project_workflow(&self, project_id: &str, workflow: &ProjectWorkflow) -> ApiResult<ProjectWorkflowView> {
        let body = json!({ "workflow": workflow });
        let answer = self.send_json("PUT", &path(project_id), body)?;
        serde_json::from_value(answer).map_err(|error| ApiError::Decode(error.to_string()))
    }
}
