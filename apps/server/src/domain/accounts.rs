//! Every account across harnesses (Settings › Accounts): each harness profile
//! with the credential it runs with, plus subscriptions connected before
//! accounts were profiles. Only the acting profile's
//! ([`crate::profile_scope::current`]): a run chooses among its owner's
//! accounts and never another profile's.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autopilot_contracts::accounts::{is_configured_account, AccountKind, AccountState, AccountStatus, AccountView};
use autopilot_contracts::credential_broker::BillingMode;
use autopilot_contracts::harnesses::{harness_credential_methods, harness_definition, harness_short_name, CredentialStorage};
use sqlx::{PgPool, Row};

use crate::profile_scope::current;

fn harness_name(harness_id: &str) -> String {
    harness_definition(harness_id).map_or_else(|| harness_id.to_string(), |definition| definition.spec.name)
}

struct Broker {
    id: String,
    harness_id: String,
    profile_id: Option<String>,
    status: Option<String>,
    revoked: bool,
    plan: Option<String>,
    display_name: Option<String>,
}

fn from_broker(row: &Broker, profile_id: Option<String>, name: String) -> AccountView {
    let status = if row.revoked {
        AccountStatus::Revoked
    } else if row.status.as_deref() == Some("needs_reconnect") {
        AccountStatus::NeedsReconnect
    } else {
        AccountStatus::Ready
    };
    let method = harness_credential_methods()
        .into_iter()
        .find(|(harness, method)| *harness == row.harness_id && method.storage == CredentialStorage::Broker)
        .map(|(_, method)| method);
    AccountView {
        profile_id,
        harness_id: row.harness_id.clone(),
        harness_name: harness_name(&row.harness_id),
        name,
        method_id: method.as_ref().map(|method| method.id.clone()),
        method_label: method.as_ref().map(|method| method.label.clone()),
        billing: Some(BillingMode::Subscription),
        kind: AccountKind::Broker,
        detail: match status {
            AccountStatus::NeedsReconnect => Some(format!("Sign in to {} again to reconnect this account.", harness_short_name(&row.harness_id))),
            AccountStatus::Revoked => Some("Revoked; runs on it stop until you add it again.".to_string()),
            _ => None,
        },
        status,
        plan: row.plan.clone(),
        broker_account_id: Some(row.id.clone()),
        source_path: None,
    }
}

pub async fn list(db: &PgPool) -> sqlx::Result<Vec<AccountView>> {
    let owner = current();
    let profiles = sqlx::query(
        "select id, harness_id, name, source_path, credential_rejected_at from harness_profiles where owner_profile_id = $1 order by harness_id, name",
    )
    .bind(&owner)
    .fetch_all(db)
    .await?;
    let credentials: Vec<(String, String)> =
        sqlx::query_as("select profile_id, kind from harness_credentials where owner_profile_id = $1").bind(&owner).fetch_all(db).await?;
    let brokers: Vec<Broker> = sqlx::query(
        "select id, harness_id, profile_id, status, revoked_at is not null as revoked, plan_type, display_name from broker_accounts
          where owner_profile_id = $1 and (status <> 'revoked' or revoked_at > now() - interval '7 days') order by created_at",
    )
    .bind(&owner)
    .fetch_all(db)
    .await?
    .iter()
    .map(|row| {
        Ok(Broker {
            id: row.try_get("id")?,
            harness_id: row.try_get("harness_id")?,
            profile_id: row.try_get("profile_id")?,
            status: row.try_get("status")?,
            revoked: row.try_get("revoked")?,
            plan: row.try_get("plan_type")?,
            display_name: row.try_get("display_name")?,
        })
    })
    .collect::<sqlx::Result<_>>()?;
    let methods = harness_credential_methods();

    let mut out = Vec::new();
    for profile in &profiles {
        let profile_id: String = profile.try_get("id")?;
        let harness_id: String = profile.try_get("harness_id")?;
        let name: String = profile.try_get("name")?;
        if let Some(broker) = brokers.iter().find(|row| row.profile_id.as_deref() == Some(&profile_id)) {
            out.push(from_broker(broker, Some(profile_id), name));
            continue;
        }
        let kind = credentials.iter().find(|(id, _)| *id == profile_id).map(|(_, kind)| kind.clone());
        let method = kind.and_then(|kind| methods.iter().find(|(_, method)| method.kind.as_deref() == Some(&kind)).map(|(_, method)| method.clone()));
        let source_path = profile.try_get::<Option<String>, _>("source_path")?.filter(|path| !path.is_empty());
        let rejected = profile.try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("credential_rejected_at")?.is_some();
        let detail = match (&method, &source_path) {
            (Some(_), _) if rejected => Some(format!(
                "{} refused this credential. Rotate it; until then it is passed over when another account can run the turn.",
                harness_short_name(&harness_id)
            )),
            (Some(_), _) => None,
            (None, Some(path)) => Some(format!("Imported from {path} on one computer. It has no credential of its own, so nothing runs on it until you add one.")),
            (None, None) => Some("No credential yet, so nothing runs on it. Add one so every computer can use it.".to_string()),
        };
        out.push(AccountView {
            profile_id: Some(profile_id),
            harness_name: harness_name(&harness_id),
            harness_id,
            name,
            method_id: method.as_ref().map(|method| method.id.clone()),
            method_label: method.as_ref().map(|method| method.label.clone()),
            billing: method.as_ref().map(|method| method.billing),
            kind: if method.is_some() { AccountKind::Vault } else { AccountKind::Local },
            status: if method.is_some() || source_path.is_some() { AccountStatus::Ready } else { AccountStatus::NoCredential },
            detail,
            plan: None,
            broker_account_id: None,
            source_path,
        });
    }
    // Subscriptions connected before accounts were profiles.
    for broker in brokers.iter().filter(|row| row.profile_id.is_none()) {
        let name = broker.display_name.clone().filter(|name| !name.is_empty()).unwrap_or_else(|| harness_short_name(&broker.harness_id));
        out.push(from_broker(broker, None, name));
    }
    Ok(out)
}

/// The harnesses that have at least one configured account: a credential
/// stored through the harness, in working order.
pub async fn harnesses_with_accounts(db: &PgPool) -> sqlx::Result<BTreeSet<String>> {
    Ok(configured(db).await?.into_keys().collect())
}

/// The configured accounts of each harness, oldest first, one whose credential was refused last.
pub async fn configured(db: &PgPool) -> sqlx::Result<BTreeMap<String, Vec<String>>> {
    let order: Vec<String> = sqlx::query_scalar(
        "select id from harness_profiles where owner_profile_id = $1 order by (credential_rejected_at is not null), created_at asc, id asc",
    )
    .bind(current())
    .fetch_all(db)
    .await?;
    let position: HashMap<&str, usize> = order.iter().enumerate().map(|(index, id)| (id.as_str(), index)).collect();
    let mut listed = list(db).await?;
    listed.sort_by_key(|account| account.profile_id.as_deref().and_then(|id| position.get(id).copied()).unwrap_or(usize::MAX));
    let mut accounts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for account in listed {
        let state = AccountState { kind: account.kind, status: account.status };
        if let (Some(profile), true) = (account.profile_id, is_configured_account(Some(&state))) {
            accounts.entry(account.harness_id).or_default().push(profile);
        }
    }
    Ok(accounts)
}

/// `rejectedAccounts`: the accounts whose credential a harness last refused.
pub async fn rejected(db: &PgPool) -> sqlx::Result<BTreeSet<String>> {
    Ok(sqlx::query_scalar("select id from harness_profiles where credential_rejected_at is not null and owner_profile_id = $1")
        .bind(current())
        .fetch_all(db)
        .await?
        .into_iter()
        .collect())
}

/// `usableAccount`: the pinned account, unless its credential was refused and another's was not.
pub fn usable_account(pinned: Option<&str>, configured: &[String], rejected: &BTreeSet<String>) -> Option<String> {
    match pinned {
        Some(pinned) if !rejected.contains(pinned) => Some(pinned.to_string()),
        _ => configured.iter().find(|profile| !rejected.contains(*profile)).cloned().or_else(|| pinned.map(str::to_string)),
    }
}

/// `withoutRejected`: the accounts less the refused ones; a harness left with none is left out.
pub fn without_rejected(accounts: &BTreeMap<String, Vec<String>>, rejected: &BTreeSet<String>) -> BTreeMap<String, Vec<String>> {
    accounts
        .iter()
        .filter_map(|(harness, profiles)| {
            let kept: Vec<String> = profiles.iter().filter(|profile| !rejected.contains(*profile)).cloned().collect();
            (!kept.is_empty()).then(|| (harness.clone(), kept))
        })
        .collect()
}

/// `isCredentialRejection`: a worker's failure that says the harness refused the lease's credential.
pub fn is_credential_rejection(error: Option<&str>) -> bool {
    error.is_some_and(|error| error.to_lowercase().contains("credential rejected:"))
}

/// `noteCredentialOutcome`: a refused credential marks its account, a completed turn clears the mark.
pub async fn note_credential_outcome(conn: &mut sqlx::PgConnection, profile_id: Option<&str>, status: &str, error: Option<&str>) -> sqlx::Result<()> {
    let Some(profile_id) = profile_id else { return Ok(()) };
    if status == "failed" && is_credential_rejection(error) {
        sqlx::query("update harness_profiles set credential_rejected_at = now() where id = $1").bind(profile_id).execute(conn).await?;
    } else if status == "completed" {
        sqlx::query("update harness_profiles set credential_rejected_at = null where id = $1 and credential_rejected_at is not null")
            .bind(profile_id)
            .execute(conn)
            .await?;
    }
    Ok(())
}
