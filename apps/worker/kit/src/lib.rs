
pub mod autopilot_mcp;
pub mod binaries;
pub mod broker;
pub mod buffers;
pub mod command;
pub mod context;
pub mod env;
pub mod git;
pub mod harness;
pub mod homes;
pub mod http;
pub mod json;
pub mod loose;
pub mod mcp;
pub mod models;
pub mod paths;
pub mod private_file;
pub mod probes;
pub mod process;
pub mod profile;
pub mod project_files;
pub mod reach;
pub mod run;
pub mod sandbox;
pub mod sessions;
pub mod testing;
pub mod tool_calls;
pub mod tools;
pub mod tree;
pub mod usage;
pub mod usage_events;

pub use context::{AdapterContext, AdapterResult, RunCredential, RunSink, Task, TaskAttachment};
pub use env::Env;
pub use harness::{WorkerHarness, WorkerPlugin};

pub fn error_text(err: &anyhow::Error) -> String {
    format!("{err:#}")
}
