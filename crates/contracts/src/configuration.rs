//! Configuration requested from the conversation (`configuration.ts`). The
//! value itself is never part of this contract.

use crate::{contract, view};

#[contract]
pub enum ConfigurationScope {
    Project,
    Account,
}

impl ConfigurationScope {
    pub fn label(self) -> &'static str {
        match self {
            ConfigurationScope::Account => "the account",
            ConfigurationScope::Project => "this project",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            ConfigurationScope::Account => "Shared by every project on this install",
            ConfigurationScope::Project => "Only this project can read it",
        }
    }
}

#[contract]
pub enum ConfigurationStatus {
    Pending,
    Set,
    Revoked,
}

pub const CONFIGURATION_STATUSES: &[&str] = ConfigurationStatus::WIRE;

/// The longest value the protected reply accepts.
pub const MAX_CONFIGURATION_VALUE: usize = 16 * 1024;

/// The only value the transcript ever shows for a stored secret.
pub const CONFIGURATION_MASK: &str = "••••••••";

#[view]
pub struct ConfigurationRequestView {
    pub id: String,
    pub project_id: String,
    pub conversation_id: String,
    pub key: String,
    pub name: String,
    pub purpose: String,
    pub destination: String,
    pub secret: bool,
    pub required: bool,
    pub requested_scope: ConfigurationScope,
    pub status: ConfigurationStatus,
    pub value_scope: Option<ConfigurationScope>,
    pub set_by: Option<String>,
    pub set_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// The agent-facing result: presence and scope, never the value.
#[view]
pub struct ConfigurationRequestResult {
    pub request_id: String,
    pub key: String,
    pub name: String,
    pub configured: bool,
    pub scope: ConfigurationScope,
    pub status: ConfigurationStatus,
    pub required: bool,
    pub created: bool,
}

pub fn configuration_status_label(status: ConfigurationStatus, required: bool) -> &'static str {
    match status {
        ConfigurationStatus::Set => "Set",
        ConfigurationStatus::Revoked => "Revoked",
        ConfigurationStatus::Pending if required => "Not set — required now",
        ConfigurationStatus::Pending => "Not set",
    }
}

/// The status line a request card shows after the value exists.
pub fn configuration_indicator(request: &ConfigurationRequestView) -> String {
    if request.status != ConfigurationStatus::Set {
        return configuration_status_label(request.status, false).to_string();
    }
    let mut parts = vec![if request.secret {
        CONFIGURATION_MASK
    } else {
        "value stored"
    }
    .to_string()];
    if let Some(scope) = request.value_scope {
        parts.push(scope.label().to_string());
    }
    if let Some(by) = request.set_by.as_deref().filter(|by| !by.is_empty()) {
        parts.push(format!("by {by}"));
    }
    if let Some(at) = request.set_at.as_deref().filter(|at| !at.is_empty()) {
        parts.push(at.to_string());
    }
    parts.join(" · ")
}
