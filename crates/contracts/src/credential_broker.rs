//! Subscription credential broker: the shared vocabulary (`credential-broker.ts`).
//!
//! The broker (in the API) is the only process allowed to spend a vendor
//! refresh token; workers receive short-lived access tokens. This module holds
//! no token and makes no vendor call.

use serde_json::Value;

use crate::harnesses::{harness_broker_method, harness_definitions, harness_short_name, CredentialStorage, HarnessBrokerProvider};
use crate::{contract, view};

/// Harnesses in effect with a broker sign-in method.
pub fn subscription_harnesses() -> Vec<String> {
    harness_definitions()
        .iter()
        .filter(|definition| definition.credentials().iter().any(|method| method.storage == CredentialStorage::Broker))
        .map(|definition| definition.id().to_string())
        .collect()
}

pub fn is_subscription_harness(value: &str) -> bool {
    subscription_harnesses().iter().any(|id| id == value)
}

pub fn subscription_harness_name(harness_id: &str) -> String {
    harness_short_name(harness_id)
}

/* ------------------------------------------------------------------ */
/* Billing                                                             */
/* ------------------------------------------------------------------ */

/// How a run pays, stated before the harness starts. A failed subscription
/// refresh never switches to credits.
#[contract(derive(Default))]
pub enum BillingMode {
    Subscription,
    #[default]
    Credits,
}

impl BillingMode {
    pub fn label(self) -> &'static str {
        match self {
            BillingMode::Subscription => "Subscription usage",
            BillingMode::Credits => "API credits",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            BillingMode::Subscription => "Draws on the subscription account connected to the credential broker.",
            BillingMode::Credits => "Billed per token against the profile's API key.",
        }
    }
}

/// Parse a stored setting without guessing: an unknown value is not billing.
pub fn normalize_billing_mode(value: &Value) -> Option<BillingMode> {
    BillingMode::from_wire(&value.as_str()?.trim().to_lowercase())
}

/// Where a run's billing choice came from.
#[contract]
pub enum BillingSource {
    Profile,
    Project,
    Default,
}

impl BillingSource {
    pub fn label(self) -> &'static str {
        match self {
            BillingSource::Profile => "profile setting",
            BillingSource::Project => "project setting",
            BillingSource::Default => "default",
        }
    }
}

fn billing_field(settings: &Value) -> Option<BillingMode> {
    let record = settings.as_object()?;
    let value = record.get("billingMode").filter(|value| !value.is_null()).or_else(|| record.get("billing"))?;
    normalize_billing_mode(value)
}

/// A profile's explicit choice; an unknown value never becomes subscription spend.
pub fn profile_billing_mode(settings: &Value) -> Option<BillingMode> {
    billing_field(settings)
}

/// A project's explicit choice, tolerating a hand-edited legacy alias.
pub fn project_billing_mode(configuration: &Value) -> Option<BillingMode> {
    billing_field(configuration)
}

/// Live evidence is a recorded test, not an assumption.
#[contract]
pub enum BillingEvidence {
    Unverified,
    Recorded,
}

impl BillingEvidence {
    pub fn label(self) -> &'static str {
        match self {
            BillingEvidence::Recorded => "Live billing test recorded",
            BillingEvidence::Unverified => "Live billing test not recorded — credit-backed until proven",
        }
    }

    /// The label a run or harness row shows for a subscription account.
    pub fn subscription_label(self) -> &'static str {
        match self {
            BillingEvidence::Recorded => "Subscription usage",
            BillingEvidence::Unverified => "Subscription usage (unverified)",
        }
    }
}

/* ------------------------------------------------------------------ */
/* Accounts                                                            */
/* ------------------------------------------------------------------ */

#[contract]
pub enum BrokerAccountStatus {
    Active,
    NeedsReconnect,
    Revoked,
}

impl BrokerAccountStatus {
    pub fn label(self) -> &'static str {
        match self {
            BrokerAccountStatus::Active => "Connected",
            BrokerAccountStatus::NeedsReconnect => "Needs reconnect",
            BrokerAccountStatus::Revoked => "Revoked",
        }
    }
}

/// The one in-app instruction after a refused or failed refresh. It never
/// suggests switching to API credits.
pub fn reconnect_instruction(harness_id: &str) -> String {
    let name = subscription_harness_name(harness_id);
    format!(
        "Sign in to {name} again, then reconnect the account in Settings. Runs on this account are paused until you do; they will not retry or switch to API credits."
    )
}

/// Why the account needs a reconnect, when the broker knows.
pub fn reconnect_reason_label(code: Option<&str>) -> &'static str {
    match code {
        Some("refresh_token_reused") => "The refresh token was already used (a second refresher spent it).",
        Some("refresh_token_expired") => "The refresh token expired.",
        Some("refresh_token_invalidated") => "The vendor revoked the refresh token.",
        Some("refresh_rejected") => "The vendor refused the refresh.",
        Some("crash_during_refresh") => "Autopilot stopped during a refresh, so the rotated token could not be saved.",
        Some("vault_unavailable") => "The broker could not open the vault key.",
        _ => "The last refresh did not succeed.",
    }
}

/// Metadata Settings shows. Never a refresh token, access token or ciphertext.
#[view]
pub struct BrokerAccountView {
    pub id: String,
    pub profile_id: Option<String>,
    pub harness_id: String,
    pub harness_name: String,
    pub display_name: String,
    /// Vendor account id (`chatgptAccountId` for Codex). Not a secret.
    pub account_id: String,
    pub plan_type: Option<String>,
    pub status: BrokerAccountStatus,
    pub status_reason: Option<String>,
    pub reconnect_reason: Option<String>,
    pub billing_evidence: BillingEvidence,
    pub billing_label: String,
    pub access_token_expires_at: Option<String>,
    pub last_refresh_at: Option<String>,
    pub last_mint_at: Option<String>,
    pub revoked_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// One harness's broker readiness, including "no account is connected".
#[view]
pub struct BrokerHarnessView {
    pub harness_id: String,
    pub harness_name: String,
    pub account: Option<BrokerAccountView>,
    pub billing_label: String,
    pub action: Option<String>,
}

#[view]
pub struct BrokerSettingsView {
    pub available: bool,
    pub detail: Option<String>,
    pub public_key: Option<String>,
    pub vault_key_sealed: bool,
    pub accounts: Vec<BrokerAccountView>,
    pub harnesses: Vec<BrokerHarnessView>,
}

/* ------------------------------------------------------------------ */
/* Wire shapes                                                         */
/* ------------------------------------------------------------------ */

/// The one response the mint endpoint returns. It never contains a refresh token.
#[view]
pub struct BrokerMintedToken {
    pub access_token: String,
    pub expires_at: String,
    pub account_id: String,
    pub plan_type: Option<String>,
    pub harness_id: String,
    /// Always `subscription`.
    pub billing: BillingMode,
    pub billing_label: String,
}

/// One account's short-lived mint capability, carried on a lease.
#[view]
pub struct LeaseBrokerCapability {
    /// Endpoint on the control plane, resolved against the worker's control base.
    pub mint_path: String,
    pub token: String,
    pub account_id: String,
    pub harness_id: String,
    pub generation: i64,
}

/// The billing decision attached to a lease before the harness spends anything.
#[view]
pub struct LeaseBilling {
    pub mode: BillingMode,
    pub label: String,
    pub source: BillingSource,
    pub account_id: Option<String>,
}

/* ------------------------------------------------------------------ */
/* Errors and budgets                                                  */
/* ------------------------------------------------------------------ */

#[contract]
pub enum BrokerErrorCode {
    BrokerUnavailable,
    CapabilityInvalid,
    AccountMissing,
    AccountRevoked,
    AccountNeedsReconnect,
    LeaseLost,
    VaultUnavailable,
    RefreshFailed,
    NoSubscriptionAccount,
}

#[view]
pub struct BrokerErrorBody {
    pub code: BrokerErrorCode,
    pub message: String,
}

pub const BROKER_UNAVAILABLE_MESSAGE: &str = "The credential broker is unavailable, so a subscription token cannot be minted. Runs that already hold a valid token continue; new runs and refreshes wait until the broker is back. Autopilot did not fall back to API credits.";

pub fn broker_error_message(code: BrokerErrorCode, detail: Option<&str>) -> String {
    match code {
        BrokerErrorCode::BrokerUnavailable => BROKER_UNAVAILABLE_MESSAGE.to_string(),
        BrokerErrorCode::CapabilityInvalid => "This run's broker capability is invalid or expired. Start a new run.".to_string(),
        BrokerErrorCode::AccountMissing => {
            "No subscription account is connected to the credential broker for this harness.".to_string()
        }
        BrokerErrorCode::AccountRevoked => "The subscription account was revoked. Sign in again and reconnect it in Settings; runs on this account will not retry or switch to API credits.".to_string(),
        BrokerErrorCode::AccountNeedsReconnect => detail
            .unwrap_or("The subscription account needs a reconnect before it can mint a token.")
            .to_string(),
        BrokerErrorCode::LeaseLost => {
            "The broker refresh lease was lost, so it stopped instead of racing another refresher.".to_string()
        }
        BrokerErrorCode::VaultUnavailable => {
            "The broker cannot open the credential vault key. Seal the vault key to the broker in Settings.".to_string()
        }
        BrokerErrorCode::RefreshFailed => detail.unwrap_or("The subscription refresh failed.").to_string(),
        BrokerErrorCode::NoSubscriptionAccount => {
            "This run is set to subscription usage, but no subscription account is connected.".to_string()
        }
    }
}

/// How long a worker waits for the broker to mint a token unless the harness
/// asks for less; a harness waits about ten seconds for a refresh reply.
pub const BROKER_REFRESH_BUDGET_MS: u64 = 8_000;
/// A minted access token is used for at most this long if the vendor omits `expires_in`.
pub const DEFAULT_ACCESS_TOKEN_TTL_MS: u64 = 45 * 60_000;
/// Refresh a little before the vendor's expiry rather than racing it.
pub const ACCESS_TOKEN_SAFETY_MARGIN_MS: u64 = 60_000;
/// The AAD used when a refresh token is encrypted under the install vault key.
pub const BROKER_REFRESH_AAD: &str = "autopilot.harness-credential.v1";

/// The public client a harness's broker refreshes with (the CLI's own).
pub type BrokerProviderDefaults = HarnessBrokerProvider;

pub fn broker_provider_defaults(harness_id: &str) -> Option<BrokerProviderDefaults> {
    harness_broker_method(harness_id)?.broker
}

/// Vendor error codes that are terminal: the account must reconnect.
pub const TERMINAL_REFRESH_ERROR_CODES: &[&str] =
    &["refresh_token_reused", "refresh_token_expired", "refresh_token_invalidated", "invalid_grant"];

pub fn is_terminal_refresh_error(code: Option<&str>) -> bool {
    code.is_some_and(|code| TERMINAL_REFRESH_ERROR_CODES.contains(&code))
}

/// A stable, non-secret reason code from a vendor response body.
pub fn vendor_refresh_error_code(body: &Value) -> String {
    if let Some(record) = body.as_object() {
        let nested = record.get("error").and_then(Value::as_object);
        let candidates = [
            record.get("code"),
            record.get("error"),
            nested.and_then(|nested| nested.get("code")),
            nested.and_then(|nested| nested.get("type")),
        ];
        for value in candidates.into_iter().flatten() {
            if let Some(text) = value.as_str() {
                if !text.trim().is_empty() {
                    return text.trim().to_string();
                }
            }
        }
    }
    "refresh_rejected".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn subscription_harnesses_come_from_broker_methods() {
        crate::harnesses::register_fixture_definitions();
        assert_eq!(subscription_harnesses(), vec!["codex", "grok"]);
        assert!(broker_provider_defaults("codex").unwrap().token_endpoint.starts_with("https://auth.openai.com"));
        assert_eq!(broker_provider_defaults("claude"), None);
    }

    #[test]
    fn billing_mode_is_read_without_guessing() {
        assert_eq!(normalize_billing_mode(&json!(" Subscription ")), Some(BillingMode::Subscription));
        assert_eq!(normalize_billing_mode(&json!("free")), None);
        assert_eq!(profile_billing_mode(&json!({ "billing": "credits" })), Some(BillingMode::Credits));
        assert_eq!(project_billing_mode(&json!([])), None);
    }

    #[test]
    fn vendor_error_codes_prefer_the_top_level() {
        assert_eq!(vendor_refresh_error_code(&json!({ "error": { "code": "refresh_token_reused" } })), "refresh_token_reused");
        assert_eq!(vendor_refresh_error_code(&json!({ "error": "invalid_grant" })), "invalid_grant");
        assert_eq!(vendor_refresh_error_code(&json!(null)), "refresh_rejected");
    }

    #[test]
    fn billing_labels_are_explicit_and_unproven_subscription_keeps_saying_so() {
        assert_eq!(normalize_billing_mode(&json!(" CREDITS ")), Some(BillingMode::Credits));
        assert_eq!(normalize_billing_mode(&json!("")), None);
        assert_eq!(normalize_billing_mode(&json!("default")), None);
        assert_eq!(BillingMode::Subscription.label(), "Subscription usage");
        assert_eq!(BillingMode::Credits.label(), "API credits");
        assert!(BillingMode::Credits.description().contains("API key"));
        assert_eq!(BillingEvidence::Unverified.label(), "Live billing test not recorded — credit-backed until proven");
        assert_eq!(BillingEvidence::Recorded.label(), "Live billing test recorded");
        assert_eq!(BillingEvidence::Unverified.subscription_label(), "Subscription usage (unverified)");
        assert_eq!(BillingEvidence::Recorded.subscription_label(), "Subscription usage");
    }

    #[test]
    fn a_reconnect_and_a_broker_error_never_suggest_credits_or_carry_a_token() {
        crate::harnesses::register_fixture_definitions();
        let text = reconnect_instruction("codex");
        assert!(text.contains("Sign in to Codex again"), "{text}");
        assert!(text.contains("will not retry or switch to API credits"));
        assert!(reconnect_reason_label(Some("refresh_token_reused")).contains("already used"));
        assert!(reconnect_reason_label(Some("crash_during_refresh")).contains("could not be saved"));
        assert!(reconnect_reason_label(Some("something_else")).contains("did not succeed"));
        assert!(broker_error_message(BrokerErrorCode::BrokerUnavailable, None).contains("did not fall back to API credits"));
        assert!(broker_error_message(BrokerErrorCode::LeaseLost, None).contains("stopped instead of racing"));
        assert!(broker_error_message(BrokerErrorCode::VaultUnavailable, None).contains("Seal the vault key"));
        for code in [BrokerErrorCode::BrokerUnavailable, BrokerErrorCode::CapabilityInvalid, BrokerErrorCode::AccountMissing, BrokerErrorCode::RefreshFailed] {
            let message = broker_error_message(code, None);
            assert!(!["Bearer", "access_token", "refresh_token="].iter().any(|secret| message.contains(secret)), "{message}");
        }
        assert_eq!(BrokerAccountStatus::NeedsReconnect.label(), "Needs reconnect");
        assert!(is_subscription_harness("grok"));
        assert!(!is_subscription_harness("claude"));
    }

    #[test]
    fn terminal_vendor_errors_are_told_from_transient_ones() {
        assert!(is_terminal_refresh_error(Some("refresh_token_reused")));
        assert!(is_terminal_refresh_error(Some("invalid_grant")));
        assert!(!is_terminal_refresh_error(Some("server_error")));
        assert_eq!(vendor_refresh_error_code(&json!({ "error": { "code": "refresh_token_invalidated" } })), "refresh_token_invalidated");
        assert_eq!(vendor_refresh_error_code(&json!({ "message": "nope" })), "refresh_rejected");
    }
}
