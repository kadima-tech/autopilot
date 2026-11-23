//! What a harness plugin is written against on the worker.
//!
//! A harness's worker half is Rust compiled into the worker: it implements
//! [`WorkerHarness`] and is listed in the worker's registry. Everything a
//! harness needs beyond its own CLI's vocabulary lives here once — spawning
//! and watching the process, the platform-owned commit, per-run homes, the
//! `autopilot` tool command, model and usage probes, OpenShell — so no
//! harness re-implements another's plumbing.

pub mod binaries;
pub mod broker;
pub mod buffers;
pub mod command;
pub mod context;
pub mod env;
pub mod gh_cli;
pub mod git;
pub mod harness;
pub mod homes;
pub mod http;
pub mod json;
pub mod loose;
pub mod models;
pub mod openshell;
pub mod paths;
pub mod process;
pub mod profile;
pub mod project_files;
pub mod run;
pub mod sandbox;
pub mod testing;
pub mod tool_calls;
pub mod tools;
pub mod tree;
pub mod usage;
pub mod usage_events;

pub use context::{AdapterContext, AdapterResult, RunCredential, RunSink, Task, TaskAttachment};
pub use env::Env;
pub use harness::{WorkerHarness, WorkerPlugin};

/// The error text a run reports: the message and its causes, the way a
/// JavaScript `err.message` read.
pub fn error_text(err: &anyhow::Error) -> String {
    format!("{err:#}")
}
