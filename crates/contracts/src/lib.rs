//! The Rust port of `packages/contracts`.
//!
//! One module per TypeScript module, with the same names and the same rules.
//! Until the API and the worker move to Rust, both implementations exist; the
//! generated fixtures in `packages/contracts/src/fixtures` (the zod conformance
//! cases, the exported constants, the composed prompts and the built-in
//! harness definitions as test data) and the shared test vectors keep them
//! identical. A change to one side changes the other in the
//! same commit.

// `#[contract]` expands to `::autopilot_contracts::...` paths, which must also
// resolve inside this crate.
extern crate self as autopilot_contracts;

pub use autopilot_contracts_derive::{contract, view};

pub mod access_grants;
pub mod applications;
pub mod schema;
pub mod database;
pub mod serde_helpers;
pub mod js;
pub mod constants;
pub mod registry;

pub mod accounts;
pub mod agent_threads;
pub mod attachments;
pub mod bug_report;
pub mod canvas;
pub mod canvas_design;
pub mod change_request;
pub mod chat;
pub mod command_line;
pub mod commit_limit;
pub mod commands;
pub mod computers;
pub mod configuration;
pub mod credential_broker;
pub mod credential_files;
pub mod design_review;
pub mod discovery;
pub mod domain;
pub mod environments;
pub mod events;
pub mod follow_ups;
pub mod git_access;
pub mod github_access;
pub mod harness;
pub mod harness_credentials;
pub mod harness_settings;
pub mod harnesses;
pub mod initiatives;
pub mod investigate;
pub mod mcp;
pub mod memory;
pub mod memory_content;
pub mod note_text;
pub mod mentions;
pub mod payloads;
pub mod planning;
pub mod pm_reports;
pub mod profiles;
pub mod pr_skill;
pub mod project_mcps;
pub mod project_vault;
pub mod project_workflow;
pub mod node_turns;
pub mod node_harness;
pub mod workflow_events;
pub mod prompt_parts;
pub mod repeat_report;
pub mod routing;
pub mod runtime_identity;
pub mod stages;
pub mod stream;
pub mod supervisor;
pub mod workstream_attention;
pub mod workstream_presentation;
pub mod tool_approval;
pub mod tools;
pub mod vault_settings;
pub mod views;
pub mod virtual_desktop;
pub mod visual_evidence;
pub mod voice;
pub mod worker;
pub mod worker_protocol;
pub mod workspace;

pub use schema::{parse, parse_opt, parse_or_empty, Contract, ContractError, Issue, IssueCode, PathSegment, Schema};
