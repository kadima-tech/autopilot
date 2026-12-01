//! The workflow canvas. It draws a project's stored workflow and writes each
//! edit back through `PUT /api/projects/:id/workflow`. A project that has not
//! saved one is shown the default workflow. The project lead is the entry.

mod plugin;
mod screen;

pub use plugin::WorkflowPlugin;
pub use screen::{PreviewFixture, PreviewState, WorkflowScreen};
