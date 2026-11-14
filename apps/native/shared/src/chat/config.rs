//! A configuration request in a chat: the destination, scope and masked
//! presence a widget shows, and the wording the protected reply uses.
//!
//! The value is never part of this type. It goes straight from the masked
//! field to the control plane and the conversation only ever sees the status
//! metadata the server projects.

use crate::de;
use serde_json::Value;

/// The one indicator a stored secret ever shows in the transcript.
pub const CONFIGURATION_MASK: &str = "••••••••";
/// Mirrors `MAX_CONFIGURATION_VALUE` in the contracts.
pub const MAX_CONFIGURATION_VALUE: usize = 16 * 1024;

/// Where a requested value lives. Project is the default; account is shared
/// only when the user deliberately chooses it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ConfigurationScope {
    #[default]
    Project,
    Account,
}

impl ConfigurationScope {
    pub const ALL: [ConfigurationScope; 2] = [ConfigurationScope::Project, ConfigurationScope::Account];

    pub fn as_str(self) -> &'static str {
        match self {
            ConfigurationScope::Project => "project",
            ConfigurationScope::Account => "account",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "account" => ConfigurationScope::Account,
            _ => ConfigurationScope::Project,
        }
    }

    /// The scope control's label.
    pub fn label(self) -> &'static str {
        match self {
            ConfigurationScope::Project => "This project",
            ConfigurationScope::Account => "Account",
        }
    }

    /// What choosing this scope means, stated before the value is submitted.
    pub fn hint(self) -> &'static str {
        match self {
            ConfigurationScope::Project => "Only this project can use it",
            ConfigurationScope::Account => "Shared by every project on this install",
        }
    }
}

/// The request as the server projected it into the `config.request` widget.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigurationRequestView {
    pub id: String,
    pub key: String,
    pub name: String,
    pub purpose: String,
    pub destination: String,
    pub secret: bool,
    pub required: bool,
    pub requested_scope: ConfigurationScope,
    /// `pending`, `set` or `revoked`.
    pub status: String,
    pub value_scope: Option<ConfigurationScope>,
    pub set_by: Option<String>,
    pub set_at: Option<String>,
}

impl ConfigurationRequestView {
    /// Parse `{ "request": { … } }`, the widget data the projection emits.
    pub fn from_data(data: &Value) -> Option<Self> {
        let request = data.get("request")?;
        let id = de::text_at(request, "id");
        if id.is_empty() {
            return None;
        }
        let scope = de::text_at(request, "valueScope");
        let set_by = de::text_at(request, "setBy");
        let set_at = de::text_at(request, "setAt");
        Some(Self {
            id,
            key: de::text_at(request, "key"),
            name: de::text_at(request, "name"),
            purpose: de::text_at(request, "purpose"),
            destination: de::text_at(request, "destination"),
            secret: !matches!(request.get("secret"), Some(Value::Bool(false))),
            required: matches!(request.get("required"), Some(Value::Bool(true))),
            requested_scope: ConfigurationScope::parse(&de::text_at(request, "requestedScope")),
            status: de::text_at(request, "status"),
            value_scope: (!scope.is_empty()).then(|| ConfigurationScope::parse(&scope)),
            set_by: (!set_by.is_empty()).then_some(set_by),
            set_at: (!set_at.is_empty()).then_some(set_at),
        })
    }

    pub fn is_set(&self) -> bool {
        self.status == "set"
    }

    pub fn is_revoked(&self) -> bool {
        self.status == "revoked"
    }

    /// A missing required value is why the card needs attention.
    pub fn required_now(&self) -> bool {
        self.required && !self.is_set()
    }

    /// The scope the protected reply starts on; the user may change it.
    pub fn default_scope(&self) -> ConfigurationScope {
        self.value_scope.unwrap_or(self.requested_scope)
    }

    /// What the card's one button says for this state.
    pub fn action_label(&self) -> &'static str {
        if self.is_set() {
            "Replace or revoke"
        } else {
            "Enter value"
        }
    }

    /// The destination line, shown before submission.
    pub fn destination_line(&self) -> String {
        match self.name.is_empty() {
            true => "the project's credential store".to_owned(),
            false if self.destination.is_empty() => format!("{} · credential store", self.name),
            false => self.destination.clone(),
        }
    }

    /// A short status line that never contains the value.
    pub fn status_text(&self, now: i64) -> String {
        if self.is_set() {
            let mut parts = vec![self
                .secret
                .then(|| CONFIGURATION_MASK.to_owned())
                .unwrap_or_else(|| "Value stored".to_owned())];
            if let Some(scope) = self.value_scope {
                parts.push(scope.label().to_owned());
            }
            if let Some(by) = &self.set_by {
                parts.push(format!("by {by}"));
            }
            if let Some(at) = &self.set_at {
                let when = crate::present::relative_time(at, now);
                if !when.is_empty() {
                    parts.push(when);
                }
            }
            parts.join(" · ")
        } else if self.is_revoked() {
            if self.required {
                "Revoked — work that needs it is blocked again".to_owned()
            } else {
                "Revoked".to_owned()
            }
        } else if self.required {
            "Not set — required now".to_owned()
        } else {
            "Not set".to_owned()
        }
    }

    /// The input refuses an empty value, and caps what the server accepts.
    pub fn validate(&self, value: &str) -> Option<String> {
        if value.trim().is_empty() {
            return Some("Enter a value before saving.".to_owned());
        }
        if value.len() > MAX_CONFIGURATION_VALUE {
            return Some("That value is too long to store.".to_owned());
        }
        None
    }

    /// What the protected reply says it will do with the submitted value.
    pub fn submit_line(&self, scope: ConfigurationScope) -> String {
        format!(
            "Saving to {} · {}",
            self.destination_line(),
            scope.hint()
        )
    }
}

/// The two commands the protected reply sends. Kept here so the native API
/// and the API tests agree on the payload shape.
pub fn save_payload(request_id: &str, value: &str, scope: ConfigurationScope) -> Value {
    serde_json::json!({ "requestId": request_id, "value": value, "scope": scope.as_str() })
}

pub fn revoke_payload(request_id: &str) -> Value {
    serde_json::json!({ "requestId": request_id })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request() -> Value {
        json!({
            "request": {
                "id": "cfg_1",
                "key": "jev-api-key",
                "name": "Jev API key",
                "purpose": "Automatic routing needs it.",
                "destination": "Jev model routing",
                "secret": true,
                "required": true,
                "requestedScope": "project",
                "status": "pending",
                "valueScope": null,
                "setBy": null,
                "setAt": null
            }
        })
    }

    #[test]
    fn a_request_parses_without_a_value_field() {
        let view = ConfigurationRequestView::from_data(&request()).expect("request");
        assert_eq!(view.id, "cfg_1");
        assert_eq!(view.name, "Jev API key");
        assert!(view.required_now());
        assert_eq!(view.action_label(), "Enter value");
        assert_eq!(view.default_scope(), ConfigurationScope::Project);
        assert_eq!(view.status_text(0), "Not set — required now");
    }

    #[test]
    fn a_set_request_shows_only_the_mask_scope_and_writer() {
        let data = json!({
            "request": {
                "id": "cfg_1", "key": "k", "name": "Key", "destination": "Routing",
                "secret": true, "required": true, "requestedScope": "project",
                "status": "set", "valueScope": "account", "setBy": "local-user",
                "setAt": "2026-11-14T01:00:00.000Z"
            }
        });
        let view = ConfigurationRequestView::from_data(&data).expect("request");
        assert!(view.is_set());
        assert!(!view.required_now());
        assert_eq!(view.action_label(), "Replace or revoke");
        let status = view.status_text(1_800_000_000);
        assert!(status.contains(CONFIGURATION_MASK));
        assert!(status.contains("Account"));
        assert!(status.contains("local-user"));
        assert!(!status.contains("super-secret"));
    }

    #[test]
    fn a_revoked_required_value_reports_the_block_again() {
        let data = json!({
            "request": {
                "id": "cfg_1", "name": "Key", "secret": true, "required": true,
                "requestedScope": "project", "status": "revoked"
            }
        });
        let view = ConfigurationRequestView::from_data(&data).expect("request");
        assert!(view.is_revoked());
        assert!(view.status_text(0).contains("blocked"));
        assert_eq!(view.action_label(), "Enter value");
    }

    #[test]
    fn validation_refuses_blank_and_oversized_values_without_echoing_them() {
        let view = ConfigurationRequestView::from_data(&request()).expect("request");
        assert_eq!(view.validate("   ").as_deref(), Some("Enter a value before saving."));
        let long = "x".repeat(MAX_CONFIGURATION_VALUE + 1);
        let error = view.validate(&long).expect("error");
        assert!(!error.contains(&long));
    }

    #[test]
    fn the_scope_choice_states_what_it_means_and_the_payload_uses_it() {
        let view = ConfigurationRequestView::from_data(&request()).expect("request");
        assert!(view
            .submit_line(ConfigurationScope::Account)
            .contains("every project"));
        assert_eq!(
            save_payload("cfg_1", "secret", ConfigurationScope::Account),
            json!({ "requestId": "cfg_1", "value": "secret", "scope": "account" })
        );
        assert_eq!(
            revoke_payload("cfg_1"),
            json!({ "requestId": "cfg_1" })
        );
    }
}
