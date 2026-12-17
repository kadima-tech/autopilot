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

pub const MAX_CONFIGURATION_VALUE: usize = 16 * 1024;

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
