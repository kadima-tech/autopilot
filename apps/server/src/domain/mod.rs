//! Control-plane logic ported from `apps/api/src/domain`, one module per
//! TypeScript module and with the same names. Contract types and rules come
//! from `autopilot-contracts`, never a copy.

pub mod access_grant_store;
pub mod access_grants;
pub mod access_inventory;
pub mod accounts;
pub mod app_settings;
pub mod approvals;
pub mod client_devices;
pub mod commands;
pub mod conductor;
pub mod configuration;
pub mod credential_broker;
pub mod design_review;
pub mod design_tickets;
pub mod harness_credentials;
pub mod harness_instances;
pub mod harness_profiles;
pub mod ids;
pub mod investigations;
pub mod jev_routing;
pub mod mcp_access;
pub mod mcp_oauth;
pub mod memory;
pub mod model_selection;
pub mod note_capture;
pub mod project_integrations;
pub mod project_mcps;
pub mod project_notes;
pub mod project_task_start;
pub mod project_vault;
pub mod project_workflow;
pub mod projects;
pub mod providers;
pub mod references;
pub mod routing;
pub mod runtime_capabilities;
pub mod runtimes;
pub mod settings_audit;
pub mod stages;
pub mod store;
pub mod tools;
pub mod usage;
pub mod vault;
pub mod views;
pub mod workspace;
