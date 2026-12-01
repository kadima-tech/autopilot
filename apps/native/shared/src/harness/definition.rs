//! A harness's declaration, as the API serves it with each harness view.
//!
//! Mirrors `HarnessDefinition` in `packages/contracts/src/harnesses/types.ts`
//! (only the parts the app uses). The app reads sign-in methods, login commands
//! and names from here and keeps no per-harness table of its own, so a new
//! harness needs no Rust change.

use serde::Deserialize;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessDefinition {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub binaries: Vec<String>,
    #[serde(default)]
    pub extra_paths: Vec<String>,
    #[serde(default)]
    pub local_login: Option<LocalLogin>,
    #[serde(default)]
    pub credentials: Vec<CredentialMethod>,
}

impl HarnessDefinition {
    /// "Codex" where the full name is "Codex CLI".
    pub fn short_name(&self) -> &str {
        self.short_name.as_deref().unwrap_or(&self.name)
    }

    pub fn broker_method(&self) -> Option<&CredentialMethod> {
        self.credentials
            .iter()
            .find(|method| method.storage == "broker")
    }

    /// The vault method a profile credential uses: the first one declared.
    pub fn vault_method(&self) -> Option<&CredentialMethod> {
        self.credentials.iter().find(|method| {
            method.storage == "vault" && method.kind.is_some() && method.env_var.is_some()
        })
    }
}

/// The CLI's own interactive sign-in on one machine.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalLogin {
    pub command: String,
    pub home_env: String,
}

/// One way to add an account for the harness.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialMethod {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// `subscription` or `credits`.
    pub billing: String,
    /// `vault` or `broker`.
    pub storage: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub env_var: Option<String>,
    #[serde(default)]
    pub field_label: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub help: Option<String>,
    #[serde(default)]
    pub max_length: Option<usize>,
    #[serde(default)]
    pub sign_in: Option<SignInSpec>,
}

/// How the vendor CLI produces the credential in a private throwaway home.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInSpec {
    pub command: Vec<String>,
    pub home_env: String,
    #[serde(default)]
    pub login_file: Option<String>,
    #[serde(default)]
    pub fields: Option<SignInFields>,
    #[serde(default)]
    pub output_pattern: Option<String>,
    #[serde(default)]
    pub terminal: bool,
    /// A device-code sign-in: where the CLI's output names the approval page.
    #[serde(default)]
    pub verification_url_pattern: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInFields {
    pub secret: Vec<String>,
    pub account_id: Vec<String>,
    #[serde(default)]
    pub email: Vec<String>,
    #[serde(default)]
    pub plan: Vec<String>,
}
