//! The allowance of each configured account.
//!
//! A configured account carries its own credential (a vault secret, or a
//! subscription the credential broker holds), so no machine has a sign-in
//! folder for it and the folder probes in `instances.rs` never see it. This
//! reads each account's allowance with that credential instead: a vault
//! secret is decrypted in memory, a broker account gets a short-lived token
//! from the control plane, and the harness's `credential_usage` hook asks the
//! provider. Nothing secret is kept, logged or reported; only the allowance is.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use autopilot_contracts::credential_broker::BillingMode;
use autopilot_contracts::harness::{HarnessUsage, HarnessUsageStatus};
use autopilot_contracts::harness_credentials::{decrypt_harness_credential, HarnessCredentialProbe};
use autopilot_contracts::harnesses::harness_credential_methods;
use autopilot_contracts::worker::{BrokerTokenRequest, BrokerTokenResult, BrokerUsageProfile, CredentialsUsage, ProfileUsageReport, WorkerToControl};
use autopilot_worker_kit::harness::UsageCredential;
use autopilot_worker_kit::usage::{empty_usage, unavailable};
use tokio::sync::oneshot;

use crate::instances::{cached_usage, forget_usage, usage_signature, NO_USAGE_SOURCE};
use crate::registry::harness;
use crate::state::Shared;

const BROKER_TOKEN_TIMEOUT: Duration = Duration::from_secs(15);

/// A minted broker token for one account, or why there is none.
#[derive(Debug, Clone, PartialEq)]
pub enum BrokerTokenAnswer {
    Ok { access_token: String, account_id: Option<String>, plan: Option<String> },
    Failed(String),
}

/// What this runtime may read the allowance of, and what it last reported.
#[derive(Default)]
pub struct ProfileUsage {
    /// Vault credentials that decrypt here, as ciphertext.
    credentials: Mutex<Vec<HarnessCredentialProbe>>,
    /// Broker-held accounts this runtime may ask a token for.
    broker_profiles: Mutex<Vec<BrokerUsageProfile>>,
    last_signature: Mutex<String>,
    reading: AtomicBool,
    pending: Mutex<HashMap<String, oneshot::Sender<BrokerTokenAnswer>>>,
}

impl ProfileUsage {
    /// A new vault delivery: these are the accounts to read from now on.
    pub fn replace(&self, credentials: Vec<HarnessCredentialProbe>, broker_profiles: Vec<BrokerUsageProfile>) {
        *self.credentials.lock().unwrap_or_else(|p| p.into_inner()) = credentials;
        *self.broker_profiles.lock().unwrap_or_else(|p| p.into_inner()) = broker_profiles;
        self.last_signature.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    /// Forget what was read for every known account: a credential may have changed.
    pub fn forget(&self) {
        let ids: Vec<String> = self
            .credentials
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|probe| probe.credential.profile_id.clone())
            .chain(self.broker_profiles.lock().unwrap_or_else(|p| p.into_inner()).iter().map(|profile| profile.profile_id.clone()))
            .collect();
        for id in ids {
            forget_usage(&cache_key(&id));
        }
    }

    /// Settle a broker token request from its `broker.token.result`.
    pub fn answer(&self, result: BrokerTokenResult) {
        let Some(sender) = self.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&result.request_id) else { return };
        let answer = match result.access_token.filter(|token| result.ok && !token.is_empty()) {
            Some(access_token) => BrokerTokenAnswer::Ok {
                access_token,
                account_id: result.account_id.flatten().filter(|id| !id.is_empty()),
                plan: result.plan_type.flatten().filter(|plan| !plan.is_empty()),
            },
            None => BrokerTokenAnswer::Failed(result.error.filter(|e| !e.is_empty()).unwrap_or_else(|| "the broker refused the token".into())),
        };
        let _ = sender.send(answer);
    }
}

fn cache_key(profile_id: &str) -> String {
    format!("profile:{profile_id}")
}

/// What to say when a harness cannot read the allowance of this kind of credential.
pub fn no_usage_source(kind: &str) -> HarnessUsage {
    let method = harness_credential_methods().into_iter().map(|(_, method)| method).find(|method| method.kind.as_deref() == Some(kind));
    match method {
        Some(method) if method.billing == BillingMode::Credits => {
            unavailable(&format!("{}: billed as API credits; the provider does not report a balance for it.", method.label))
        }
        _ => unavailable(NO_USAGE_SOURCE),
    }
}

async fn credential_usage(harness_id: &str, credential: UsageCredential) -> HarnessUsage {
    let read = match harness(harness_id) {
        Some(module) => module.credential_usage(&credential).await,
        None => None,
    };
    read.unwrap_or_else(|| no_usage_source(&credential.kind))
}

fn reads(harness_id: &str) -> bool {
    harness(harness_id).is_some_and(|module| module.reads_credential_usage())
}

async fn vault_usage(vault_key: &str, probe: &HarnessCredentialProbe) -> HarnessUsage {
    let credential = &probe.credential;
    cached_usage(&cache_key(&credential.profile_id), async {
        if !reads(&probe.harness_id) {
            return Ok(no_usage_source(&credential.kind));
        }
        let Ok(value) = decrypt_harness_credential(vault_key, &credential.ciphertext) else {
            return Ok(empty_usage(
                &format!("{} could not be decrypted on this runtime, so its usage cannot be read.", credential.env_var),
                HarnessUsageStatus::Error,
            ));
        };
        Ok(credential_usage(&probe.harness_id, UsageCredential { kind: credential.kind.clone(), value, account_id: None, plan: None }).await)
    })
    .await
}

async fn broker_usage(shared: &Arc<Shared>, profile: &BrokerUsageProfile) -> HarnessUsage {
    cached_usage(&cache_key(&profile.profile_id), async {
        // Ask the broker for a token only when something can use it.
        if !reads(&profile.harness_id) {
            return Ok(no_usage_source("broker"));
        }
        match request_broker_token(shared, &profile.profile_id).await {
            BrokerTokenAnswer::Failed(error) => Ok(empty_usage(&format!("Usage is unavailable: {error}"), HarnessUsageStatus::Error)),
            BrokerTokenAnswer::Ok { access_token, account_id, plan } => Ok(credential_usage(
                &profile.harness_id,
                UsageCredential { kind: "broker".into(), value: access_token, account_id, plan },
            )
            .await),
        }
    })
    .await
}

/// Ask the control plane for a broker token over this runtime's socket; an
/// unanswered request fails after a timeout rather than holding the read.
async fn request_broker_token(shared: &Arc<Shared>, profile_id: &str) -> BrokerTokenAnswer {
    let mut id = [0u8; 16];
    let _ = getrandom::getrandom(&mut id);
    let request_id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
    let (sender, receiver) = oneshot::channel();
    shared.usage.pending.lock().unwrap_or_else(|p| p.into_inner()).insert(request_id.clone(), sender);
    if !shared.connected() {
        shared.usage.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&request_id);
        return BrokerTokenAnswer::Failed("the runtime is not connected to the control plane".into());
    }
    let request = WorkerToControl::BrokerToken(BrokerTokenRequest { request_id: request_id.clone(), profile_id: profile_id.to_owned() });
    if let Ok(value) = serde_json::to_value(request) {
        shared.send(value);
    }
    match tokio::time::timeout(BROKER_TOKEN_TIMEOUT, receiver).await {
        Ok(Ok(answer)) => answer,
        _ => {
            shared.usage.pending.lock().unwrap_or_else(|p| p.into_inner()).remove(&request_id);
            BrokerTokenAnswer::Failed("the control plane did not answer the broker token request".into())
        }
    }
}

/// Change signature of a set of reports, so an unchanged allowance is not sent again.
pub fn profile_usage_signature(reports: &[ProfileUsageReport]) -> String {
    let mut rows: Vec<String> = reports.iter().map(|report| format!("{}:{}", report.profile_id, usage_signature(&report.usage))).collect();
    rows.sort();
    rows.join("|")
}

/// Read every configured account's allowance and report it when it changed.
/// Runs after the vault arrives and on every rescan; the usage cache keeps
/// provider calls to one per account per cooldown, and one read runs at a time.
pub async fn report(shared: Arc<Shared>) {
    let credentials = shared.usage.credentials.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let brokers = shared.usage.broker_profiles.lock().unwrap_or_else(|p| p.into_inner()).clone();
    if credentials.is_empty() && brokers.is_empty() {
        return;
    }
    if shared.usage.reading.swap(true, Ordering::SeqCst) {
        return;
    }
    let vault_key = shared.vault.lock().unwrap_or_else(|p| p.into_inner()).key.clone();
    let mut reads = Vec::new();
    if let Some(key) = vault_key.as_deref() {
        for probe in &credentials {
            reads.push(futures::future::Either::Left(async move {
                ProfileUsageReport { profile_id: probe.credential.profile_id.clone(), usage: vault_usage(key, probe).await }
            }));
        }
    }
    for profile in &brokers {
        let shared = &shared;
        reads.push(futures::future::Either::Right(async move {
            ProfileUsageReport { profile_id: profile.profile_id.clone(), usage: broker_usage(shared, profile).await }
        }));
    }
    let profiles = futures::future::join_all(reads).await;
    let signature = profile_usage_signature(&profiles);
    let changed = !profiles.is_empty() && *shared.usage.last_signature.lock().unwrap_or_else(|p| p.into_inner()) != signature;
    if changed && shared.connected() {
        if let Ok(value) = serde_json::to_value(WorkerToControl::CredentialsUsage(CredentialsUsage { profiles })) {
            shared.send(value);
            *shared.usage.last_signature.lock().unwrap_or_else(|p| p.into_inner()) = signature;
        }
    }
    shared.usage.reading.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broker_answer_settles_its_request() {
        let usage = ProfileUsage::default();
        let (sender, mut receiver) = oneshot::channel();
        usage.pending.lock().unwrap().insert("q".into(), sender);
        usage.answer(BrokerTokenResult {
            request_id: "q".into(),
            ok: true,
            access_token: Some("tok".into()),
            account_id: Some(Some("acct".into())),
            plan_type: Some(None),
            error: None,
        });
        assert_eq!(
            receiver.try_recv().unwrap(),
            BrokerTokenAnswer::Ok { access_token: "tok".into(), account_id: Some("acct".into()), plan: None }
        );
        let (sender, mut receiver) = oneshot::channel();
        usage.pending.lock().unwrap().insert("r".into(), sender);
        usage.answer(BrokerTokenResult { request_id: "r".into(), ok: false, access_token: None, account_id: None, plan_type: None, error: None });
        assert_eq!(receiver.try_recv().unwrap(), BrokerTokenAnswer::Failed("the broker refused the token".into()));
    }
}
