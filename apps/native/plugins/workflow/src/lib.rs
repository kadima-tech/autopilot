//! The workflow canvas. It draws whatever a [`CanvasSource`] hands it.
//! [`StubCanvas`] is that source until the workflow model (plugin-contributed
//! nodes, and links, triggers and an entry that actually run) is connected.
//! This crate does not read or write a project's stored workflow.

mod plugin;
mod screen;

pub use plugin::WorkflowPlugin;
pub use screen::WorkflowScreen;
