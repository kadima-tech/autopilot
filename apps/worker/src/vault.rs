//! The vault key and the one credential a run may decrypt.
//!
//! A decrypted value lives in the run's [`RunCredential`] and the harness
//! child's environment for the turn, and nowhere else. Every path out of the
//! run goes through one [`Redactor`].

use autopilot_contracts::harness_credentials::{decrypt_harness_credential, open_sealed_vault_key, HarnessCredentialProbe, LeaseCredential, SealedBoxEnvelope};
use autopilot_contracts::worker::CredentialReadiness;
use autopilot_worker_kit::RunCredential;
use serde_json::Value;

/// Open the vault key `hello.ok` sealed to this runtime. A failure is real
/// misconfiguration (a changed key, say) and carries no key material.
pub fn unseal_vault_key(envelope: &SealedBoxEnvelope, secret_key: &str) -> anyhow::Result<String> {
    open_sealed_vault_key(envelope, secret_key).map_err(|_| {
        anyhow::anyhow!("this runtime could not unwrap the vault key; its key may have changed. Approve it again and rewrap the vault.")
    })
}

/// Decrypt one lease credential in memory. A credential that cannot be
/// opened fails the run; it never falls back to a machine login.
pub fn decrypt_lease_credential(vault_key: &str, credential: &LeaseCredential) -> anyhow::Result<RunCredential> {
    let rejected = || anyhow::anyhow!("credential rejected: {} could not be decrypted for this run. Rotate it in Settings.", credential.env_var);
    let value = decrypt_harness_credential(vault_key, &credential.ciphertext).map_err(|_| rejected())?;
    if value.trim().is_empty() {
        return Err(rejected());
    }
    Ok(RunCredential { profile_id: credential.profile_id.clone(), kind: credential.kind.clone(), env_var: credential.env_var.clone(), value })
}

/// Probe-only readiness: decrypt, report, drop the plaintext.
pub fn credential_probe_result(vault_key: &str, probe: &HarnessCredentialProbe) -> CredentialReadiness {
    let credential = &probe.credential;
    match decrypt_harness_credential(vault_key, &credential.ciphertext) {
        Ok(_) => CredentialReadiness { profile_id: credential.profile_id.clone(), ready: true, detail: None },
        Err(_) => CredentialReadiness {
            profile_id: credential.profile_id.clone(),
            ready: false,
            detail: Some(Some(format!("{} could not be decrypted on this runtime; rewrap the vault for its current key.", credential.env_var))),
        },
    }
}

/// Removes a run's secrets from anything before it leaves the process. Only
/// exact values are replaced: a credential has no safe substrings.
#[derive(Default, Clone)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    pub fn add(&mut self, secret: &str) {
        if !secret.is_empty() && !self.secrets.iter().any(|known| known == secret) {
            self.secrets.push(secret.to_owned());
        }
    }

    pub fn text(&self, value: &str) -> String {
        self.secrets.iter().fold(value.to_owned(), |text, secret| text.replace(secret.as_str(), "[redacted]"))
    }

    /// Redact strings anywhere in a value, eight levels deep.
    pub fn value(&self, value: Value) -> Value {
        if self.secrets.is_empty() {
            return value;
        }
        self.walk(value, 0)
    }

    fn walk(&self, value: Value, depth: usize) -> Value {
        if depth > 8 {
            return value;
        }
        match value {
            Value::String(text) => Value::String(self.text(&text)),
            Value::Array(items) => Value::Array(items.into_iter().map(|item| self.walk(item, depth + 1)).collect()),
            Value::Object(map) => Value::Object(map.into_iter().map(|(key, item)| (key, self.walk(item, depth + 1))).collect()),
            other => other,
        }
    }
}

/// Whether a harness failure looks like it refused the credential. Narrow on
/// purpose: a generic "permission denied" is usually the sandbox.
pub fn looks_like_credential_rejection(message: &str) -> bool {
    const NEEDLES: [&str; 23] = [
        "401",
        "403",
        "unauthorized",
        "invalid api key",
        "incorrect api key",
        "invalid_api_key",
        "authentication failed",
        "authentication error",
        "authentication_error",
        "auth failed",
        "not logged in",
        "login required",
        "sign in to",
        "sign-in",
        "token expired",
        "expired token",
        "oauth token",
        "invalid x-api-key",
        "no api key",
        "missing api key",
        "api key is invalid",
        "invalid_grant",
        "credit balance is too low",
    ];
    let text = message.to_lowercase();
    NEEDLES.iter().any(|needle| text.contains(needle))
}

/// The one actionable failure for a refused credential.
pub fn credential_rejected_message(harness: &str, env_var: &str) -> String {
    format!("credential rejected: {harness} refused {env_var}. Rotate it in Settings.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::harness_credentials::{create_vault_key, encrypt_harness_credential};
    use serde_json::json;

    fn lease_credential(vault_key: &str, value: &str) -> LeaseCredential {
        LeaseCredential {
            profile_id: "hp_1".into(),
            kind: "anthropic_api_key".into(),
            env_var: "ANTHROPIC_API_KEY".into(),
            ciphertext: encrypt_harness_credential(vault_key, value, None).unwrap(),
        }
    }

    #[test]
    fn a_lease_credential_decrypts_only_with_its_vault_key() {
        let key = create_vault_key().unwrap();
        let credential = lease_credential(&key, "sk-secret");
        assert_eq!(decrypt_lease_credential(&key, &credential).unwrap().value, "sk-secret");
        let other = create_vault_key().unwrap();
        let error = decrypt_lease_credential(&other, &credential).unwrap_err().to_string();
        assert!(error.contains("ANTHROPIC_API_KEY") && !error.contains("sk-secret"));
        let probe = HarnessCredentialProbe { credential, harness_id: "claude".into() };
        assert!(credential_probe_result(&key, &probe).ready);
        assert!(!credential_probe_result(&other, &probe).ready);
    }

    #[test]
    fn redaction_reaches_nested_values() {
        let mut redactor = Redactor::default();
        redactor.add("tok");
        assert_eq!(redactor.text("a tok b"), "a [redacted] b");
        assert_eq!(redactor.value(json!({ "x": ["tok", { "y": "tok!" }], "n": 1 })), json!({ "x": ["[redacted]", { "y": "[redacted]!" }], "n": 1 }));
    }

    #[test]
    fn only_auth_wording_reads_as_a_rejected_credential() {
        assert!(looks_like_credential_rejection("HTTP 401 Unauthorized"));
        assert!(!looks_like_credential_rejection("permission denied: /tmp"));
    }
}
