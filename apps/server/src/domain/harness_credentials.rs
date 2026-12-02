//! Credential metadata for the harness views, and what an approved runtime is
//! sent on connecting. Port of `credentialSummaries`, `credentialKeyForProfile`,
//! `vaultEnvelopeForRuntime` and `credentialProbesForRuntime` in
//! `apps/api/src/domain/harness-credentials.ts`; storing credentials and
//! sealing them into leases is still the TypeScript API's.

use std::collections::HashMap;

use autopilot_contracts::harness_credentials::{
    credential_spec_for_kind, is_credential_ciphertext, is_sealed_box_envelope, HarnessCredentialSummary,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::iso;
use crate::domain::vault::INSTALL_VAULT_ID;
use crate::plugins::refresh_harness_registry;

/// The key a profile's allowance and run serialisation are counted under.
pub fn credential_key_for_profile(profile_id: &str) -> Option<String> {
    (!profile_id.is_empty()).then(|| format!("credential:{profile_id}"))
}

/// Each profile's credentials, oldest first, by profile id. Never a value.
pub async fn credential_summaries(db: &PgPool) -> sqlx::Result<HashMap<String, Vec<HarnessCredentialSummary>>> {
    let rows: Vec<(String, String, DateTime<Utc>)> =
        sqlx::query_as("select profile_id, kind, created_at from harness_credentials order by created_at asc").fetch_all(db).await?;
    let mut by_profile: HashMap<String, Vec<HarnessCredentialSummary>> = HashMap::new();
    for (profile_id, kind, created_at) in rows {
        let Some(spec) = credential_spec_for_kind(&kind) else { continue };
        by_profile.entry(profile_id).or_default().push(HarnessCredentialSummary {
            kind: spec.kind,
            env_var: spec.env_var,
            created_at: iso(created_at),
        });
    }
    Ok(by_profile)
}

/// The vault key sealed to this runtime's current key, or null.
pub async fn vault_envelope_for_runtime(db: &PgPool, runtime_id: &str, fingerprint: Option<&str>) -> sqlx::Result<Value> {
    let Some(fingerprint) = fingerprint else { return Ok(Value::Null) };
    let envelope: Option<Value> = sqlx::query_scalar(
        "select envelope from credential_vault_recipients
          where vault_id = $1 and recipient_kind = 'runtime' and recipient_id = $2
            and recipient_fingerprint = $3
          limit 1",
    )
    .bind(INSTALL_VAULT_ID)
    .bind(runtime_id)
    .bind(fingerprint)
    .fetch_optional(db)
    .await?;
    Ok(envelope.filter(is_sealed_box_envelope).unwrap_or(Value::Null))
}

/// The credential ciphertexts this runtime can open. A profile whose vault is
/// not wrapped for its key is left out: a lease would fail.
pub async fn credential_probes_for_runtime(db: &PgPool, runtime_id: &str, fingerprint: Option<&str>) -> anyhow::Result<Vec<Value>> {
    let Some(fingerprint) = fingerprint else { return Ok(Vec::new()) };
    refresh_harness_registry(db).await?;
    let rows: Vec<(String, String, String, Value)> = sqlx::query_as(
        "select hc.profile_id, hc.harness_id, hc.kind, hc.ciphertext
           from harness_credentials hc
           join credential_vault_recipients r
             on r.vault_id = hc.vault_id
            and r.recipient_kind = 'runtime'
            and r.recipient_id = $1
            and r.recipient_fingerprint = $2
          order by hc.profile_id",
    )
    .bind(runtime_id)
    .bind(fingerprint)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(profile_id, harness_id, kind, ciphertext)| {
            let spec = credential_spec_for_kind(&kind)?;
            is_credential_ciphertext(&ciphertext).then(|| {
                json!({ "profileId": profile_id, "harnessId": harness_id, "kind": spec.kind, "envVar": spec.env_var, "ciphertext": ciphertext })
            })
        })
        .collect())
}
