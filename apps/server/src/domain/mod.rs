//! Control-plane logic ported from `apps/api/src/domain`, one module per
//! TypeScript module and with the same names. Contract types and rules come
//! from `autopilot-contracts`, never a copy.

pub mod app_settings;
pub mod client_devices;
pub mod commands;
pub mod ids;
pub mod jev_routing;
pub mod mcp_access;
pub mod memory;
pub mod model_selection;
pub mod project_notes;
pub mod project_workflow;
pub mod projects;
pub mod references;
pub mod routing;
pub mod runtime_capabilities;
pub mod settings_audit;
pub mod stages;
pub mod store;
pub mod tools;
pub mod usage;
pub mod workspace;
