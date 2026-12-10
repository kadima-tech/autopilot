//! The vault key and the one credential a run may decrypt.
//!
//! A decrypted value lives in the run's [`RunCredential`] and the harness
//! child's environment for the turn, and nowhere else. Every path out of the
//! run goes through one [`Redactor`].

use autopilot_contracts::harness_credentials::{decrypt_harness_credential, open_sealed_vault_key, HarnessCredentialProbe, LeaseCredential, SealedBoxEnvelope};
use autopilot_contracts::redaction::{redact_credentials, REDACTED};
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

/// Removes a run's secrets from anything before it leaves the process: the
/// exact values this run was given (a credential has no safe substrings),
/// then anything shaped like a credential (the shared
/// [`autopilot_contracts::redaction::redact_credentials`] rules), so a key
/// the agent read from a file or its environment does not reach the
/// control plane's events, logs or errors either.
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
        let known = self.secrets.iter().fold(value.to_owned(), |text, secret| text.replace(secret.as_str(), REDACTED));
        redact_credentials(&known, &[])
    }

    /// Redact strings anywhere in a value, eight levels deep.
    pub fn value(&self, value: Value) -> Value {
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

/// Whether a harness CLI's own failure says it refused its credential.
///
/// Each phrase is one a harness or its vendor's API prints for a bad key or
/// sign-in. Bare status codes and words like "sign-in" are left out: they
/// also appear in tool output and in what an agent writes.
pub fn looks_like_credential_rejection(detail: &str) -> bool {
    const SAID: [&str; 21] = [
        "invalid api key",
        "incorrect api key",
        "invalid_api_key",
        "invalid x-api-key",
        "api key is invalid",
        "missing api key",
        "no api key",
        "authentication_error",
        "invalid bearer token",
        "oauth token has expired",
        "oauth token has been revoked",
        "oauth token is invalid",
        "please run /login",
        "not logged in",
        "api error: 401",
        "401 unauthorized",
        "token_expired",
        "token has expired",
        "refresh token was already used",
        "invalid_grant",
        "credit balance is too low",
    ];
    let text = detail.to_lowercase();
    SAID.iter().any(|said| text.contains(said))
}

/// The one actionable failure for a refused credential, with the harness's
/// own first line so the reason is never a guess.
pub fn credential_rejected_message(harness: &str, env_var: &str, detail: &str) -> String {
    let said = detail.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("nothing");
    let said = autopilot_contracts::js::truncate(said, 240);
    format!("credential rejected: {harness} refused {env_var}. Rotate it in Settings. ({harness} said: {said})")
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
    fn a_credential_the_run_was_not_given_is_redacted_by_its_shape() {
        let redactor = Redactor::default();
        assert_eq!(redactor.text("cat ~/.env -> OPENAI_API_KEY=sk-proj-AAAAAAAAAAAAAAAAAAAAAAAA"), "cat ~/.env -> OPENAI_API_KEY=[redacted]");
        assert_eq!(redactor.value(json!({ "output": "max_tokens: 4096" })), json!({ "output": "max_tokens: 4096" }), "ordinary output is kept");
    }

    #[test]
    fn only_a_harness_auth_failure_reads_as_a_rejected_credential() {
        for said in [
            "Invalid API key · Please run /login",
            r#"API Error: 401 {"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
            "OAuth token has expired. Please run /login",
            "unexpected status 401 Unauthorized: Incorrect API key provided",
            "Credit balance is too low",
        ] {
            assert!(looks_like_credential_rejection(said), "{said}");
        }
        for said in [
            "permission denied: /tmp",
            "remote: Invalid username or token. Password authentication is not supported for Git operations. fatal: Authentication failed for 'https://github.com/o/r.git'",
            "The endpoint answers 401 until the sign-in page sets a cookie",
            "HTTP 403 from the registry; sign in to npm",
            "error_max_turns",
        ] {
            assert!(!looks_like_credential_rejection(said), "{said}");
        }
    }

    #[test]
    fn a_rejected_credential_keeps_what_the_harness_said() {
        assert_eq!(
            credential_rejected_message("claude", "CLAUDE_CODE_OAUTH_TOKEN", "\nInvalid API key · Please run /login\nmore"),
            "credential rejected: claude refused CLAUDE_CODE_OAUTH_TOKEN. Rotate it in Settings. (claude said: Invalid API key · Please run /login)"
        );
    }
}
