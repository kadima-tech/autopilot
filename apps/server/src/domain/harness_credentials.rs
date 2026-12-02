//! Credential metadata for the harness views. Port of `credentialSummaries`
//! and `credentialKeyForProfile` in `apps/api/src/domain/harness-credentials.ts`;
//! storing and handing out credentials is still the TypeScript API's.

use std::collections::HashMap;

use autopilot_contracts::harness_credentials::{credential_spec_for_kind, HarnessCredentialSummary};
use chrono::{DateTime, Utc};
use sqlx::PgPool;

use crate::db::iso;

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
