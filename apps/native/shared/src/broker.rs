//! Subscription credential broker: the app's read model and wording.
//!
//! The API owns the refresh lineage and the vendor call. The native app shows
//! which account backs a harness, whether it needs a reconnect, and whether a
//! live billing test has actually been recorded. That last distinction matters:
//! a successful token does not prove how the vendor billed it, so an
//! unrecorded harness keeps saying "credit-backed".

use serde::Deserialize;

/// One subscription account as Settings shows it. Never a token or ciphertext.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrokerAccountView {
    pub id: String,
    pub harness_id: String,
    pub harness_name: String,
    pub display_name: String,
    pub account_id: String,
    pub plan_type: Option<String>,
    /// `active`, `needs_reconnect` or `revoked`.
    pub status: String,
    pub status_reason: Option<String>,
    pub reconnect_reason: Option<String>,
    pub billing_evidence: String,
    pub billing_label: String,
    pub access_token_expires_at: Option<String>,
    pub last_refresh_at: Option<String>,
    pub last_mint_at: Option<String>,
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl BrokerAccountView {
    pub fn needs_reconnect(&self) -> bool {
        self.status == "needs_reconnect"
    }

    pub fn revoked(&self) -> bool {
        self.status == "revoked"
    }

    pub fn evidence_recorded(&self) -> bool {
        self.billing_evidence == "recorded"
    }

    /// "Codex · Personal · plus"; the account id stays available but is not the
    /// primary label.
    pub fn title(&self) -> String {
        let name = if self.display_name.trim().is_empty() {
            self.harness_name.clone()
        } else {
            self.display_name.clone()
        };
        match self.plan_type.as_deref().filter(|plan| !plan.is_empty()) {
            Some(plan) => format!("{name} · {plan}"),
            None => name,
        }
    }
}

/// One harness's broker readiness, including "no account connected".
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrokerHarnessView {
    pub harness_id: String,
    pub harness_name: String,
    pub account: Option<BrokerAccountView>,
    pub billing_label: String,
    pub action: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BrokerSettingsView {
    pub available: bool,
    pub detail: Option<String>,
    pub public_key: Option<String>,
    pub vault_key_sealed: bool,
    pub accounts: Vec<BrokerAccountView>,
    pub harnesses: Vec<BrokerHarnessView>,
}

impl BrokerSettingsView {
    pub fn account(&self, id: &str) -> Option<&BrokerAccountView> {
        self.accounts.iter().find(|account| account.id == id)
    }

    /// Accounts a human has to act on, needs-reconnect first.
    pub fn attention(&self) -> Vec<&BrokerAccountView> {
        let mut out: Vec<&BrokerAccountView> = self
            .accounts
            .iter()
            .filter(|account| account.needs_reconnect() || account.revoked())
            .collect();
        out.sort_by_key(|account| if account.needs_reconnect() { 0 } else { 1 });
        out
    }
}

pub fn account_status_label(status: &str) -> &'static str {
    match status {
        "active" => "Connected",
        "needs_reconnect" => "Needs reconnect",
        "revoked" => "Revoked",
        _ => "Unknown",
    }
}

/// The billing label a harness currently deserves.
///
/// A connected but unproven subscription account still reads as unverified, so
/// the app never claims subscription billing without the recorded test.
pub fn harness_billing_label(harness: &BrokerHarnessView) -> String {
    match harness.account.as_ref() {
        Some(account) if !account.billing_label.is_empty() => account.billing_label.clone(),
        _ if !harness.billing_label.is_empty() => harness.billing_label.clone(),
        _ => "API credits".to_owned(),
    }
}

/// The clear in-app re-login, or `None` when the account is healthy.
pub fn reconnect_banner(account: &BrokerAccountView) -> Option<String> {
    if !account.needs_reconnect() {
        return None;
    }
    let reason = account
        .reconnect_reason
        .as_deref()
        .filter(|reason| !reason.is_empty())
        .unwrap_or("The last refresh did not succeed.");
    Some(format!(
        "{} {} Sign in to {} again, then reconnect it. Runs on this account are paused and will not retry or switch to API credits.",
        account.harness_name,
        reason,
        account.harness_name,
    ))
}

/// Why no subscription token can be minted, shown above the account list.
pub fn broker_unavailable_banner(settings: &BrokerSettingsView) -> Option<String> {
    if settings.available {
        return None;
    }
    Some(settings.detail.clone().unwrap_or_else(|| {
        "The credential broker is not configured; subscription runs cannot start.".to_owned()
    }))
}

/// The seal prompt: the broker cannot open the vault key until the app seals it.
pub fn vault_seal_banner(settings: &BrokerSettingsView) -> Option<String> {
    if !settings.available || settings.vault_key_sealed || settings.public_key.is_none() {
        return None;
    }
    Some(
        "The vault key is not sealed to the broker yet. Seal it before a subscription run can mint a token."
            .to_owned(),
    )
}

/// A compact Settings summary, e.g. `2 connected · 1 needs reconnect`.
pub fn broker_summary(settings: &BrokerSettingsView) -> String {
    if !settings.available {
        return "Broker not configured".to_owned();
    }
    if settings.accounts.is_empty() {
        return "No subscription accounts".to_owned();
    }
    let connected = settings
        .accounts
        .iter()
        .filter(|account| account.status == "active")
        .count();
    let reconnect = settings
        .accounts
        .iter()
        .filter(|account| account.needs_reconnect())
        .count();
    let mut parts = vec![format!("{connected} connected")];
    if reconnect > 0 {
        parts.push(format!("{reconnect} needs reconnect"));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(status: &str, evidence: &str) -> BrokerAccountView {
        BrokerAccountView {
            id: "br_1".into(),
            harness_id: "codex".into(),
            harness_name: "Codex".into(),
            display_name: "Personal".into(),
            account_id: "acct".into(),
            plan_type: Some("plus".into()),
            status: status.into(),
            status_reason: Some("refresh_token_reused".into()),
            reconnect_reason: Some("The refresh token was already used.".into()),
            billing_evidence: evidence.into(),
            billing_label: if evidence == "recorded" {
                "Subscription usage".into()
            } else {
                "Subscription usage (unverified)".into()
            },
            ..Default::default()
        }
    }

    #[test]
    fn an_unproven_subscription_keeps_saying_unverified() {
        let harness = BrokerHarnessView {
            harness_id: "codex".into(),
            harness_name: "Codex".into(),
            account: Some(account("active", "unverified")),
            billing_label: "Subscription usage (unverified)".into(),
            action: None,
        };
        assert_eq!(
            harness_billing_label(&harness),
            "Subscription usage (unverified)"
        );
        let recorded = BrokerHarnessView {
            account: Some(account("active", "recorded")),
            ..harness
        };
        assert_eq!(harness_billing_label(&recorded), "Subscription usage");
    }

    #[test]
    fn a_needs_reconnect_account_names_the_action_and_refuses_fallback() {
        let banner = reconnect_banner(&account("needs_reconnect", "unverified")).expect("banner");
        assert!(banner.contains("Sign in to Codex again"));
        assert!(banner.contains("will not retry or switch to API credits"));
        assert_eq!(reconnect_banner(&account("active", "unverified")), None);
    }

    #[test]
    fn the_broker_banners_are_explicit_about_what_is_missing() {
        let unavailable = BrokerSettingsView {
            available: false,
            detail: Some("Set AUTOPILOT_BROKER_SECRET_KEY".into()),
            ..Default::default()
        };
        assert!(broker_unavailable_banner(&unavailable)
            .unwrap()
            .contains("AUTOPILOT_BROKER_SECRET_KEY"));
        let unsealed = BrokerSettingsView {
            available: true,
            public_key: Some("x25519:key".into()),
            vault_key_sealed: false,
            ..Default::default()
        };
        assert!(vault_seal_banner(&unsealed).unwrap().contains("not sealed"));
        assert_eq!(broker_summary(&unsealed), "No subscription accounts");
        assert_eq!(account_status_label("needs_reconnect"), "Needs reconnect");
    }

    #[test]
    fn the_account_title_prefers_the_human_name() {
        let one = account("active", "unverified");
        assert_eq!(one.title(), "Personal · plus");
    }
}
