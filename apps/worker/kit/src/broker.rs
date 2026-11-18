//! Worker-side broker client.
//!
//! A worker never refreshes a subscription token. It presents the lease-bound
//! capability to the control plane's mint endpoint and receives a short-lived
//! access token; the refresh token is not in this process, the request or the
//! response.

use std::time::Duration;

use autopilot_contracts::credential_broker::{is_subscription_harness, BillingMode, BrokerMintedToken, LeaseBrokerCapability, BROKER_REFRESH_BUDGET_MS};
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub enum MintResult {
    Ok(BrokerMintedToken),
    Failed { error: String, code: Option<String> },
}

/// Resolve the capability's path against the worker's control-plane base.
/// The path is joined relative to the base so a reverse-proxy prefix survives.
pub fn broker_mint_url(control_base: Option<&str>, mint_path: &str) -> Option<String> {
    let base = control_base.filter(|base| !base.is_empty())?;
    let base = if base.ends_with('/') { base.to_owned() } else { format!("{base}/") };
    let parsed = reqwest::Url::parse(&base).ok()?;
    parsed.join(mint_path.trim_start_matches('/')).ok().map(|url| url.to_string())
}

/// Ask the broker for one access token, within a budget below the vendor's
/// own callback budget, so a slow broker is a clear error instead of a hang.
pub async fn mint_access_token(
    control_base: Option<&str>,
    capability: &LeaseBrokerCapability,
    timeout: Option<Duration>,
    force_refresh: bool,
) -> MintResult {
    let Some(url) = broker_mint_url(control_base, &capability.mint_path) else {
        return MintResult::Failed {
            code: Some("broker_unavailable".into()),
            error: "the worker has no control-plane URL for the credential broker".into(),
        };
    };
    let timeout = timeout.unwrap_or(Duration::from_millis(BROKER_REFRESH_BUDGET_MS));
    let body = if force_refresh { json!({ "forceRefresh": true }) } else { json!({}) };
    let response = match crate::http::client().post(&url).bearer_auth(&capability.token).json(&body).timeout(timeout).send().await {
        Ok(response) => response,
        Err(err) => {
            return MintResult::Failed {
                code: Some("broker_unavailable".into()),
                error: if err.is_timeout() {
                    format!("the credential broker did not answer within {}ms", timeout.as_millis())
                } else {
                    "the credential broker could not be reached".into()
                },
            }
        }
    };
    let status = response.status();
    let body: Value = response.json().await.unwrap_or_else(|_| json!({}));
    let text = |key: &str| body.get(key).and_then(Value::as_str).map(str::to_owned);
    let access_token = text("accessToken").filter(|token| !token.is_empty());
    let (true, Some(access_token)) = (status.is_success(), access_token) else {
        return MintResult::Failed {
            code: text("code"),
            error: text("error")
                .filter(|error| !error.is_empty())
                .unwrap_or_else(|| format!("the credential broker refused the mint (HTTP {})", status.as_u16())),
        };
    };
    let harness_id = text("harnessId").filter(|id| is_subscription_harness(id)).unwrap_or_default();
    MintResult::Ok(BrokerMintedToken {
        access_token,
        expires_at: text("expiresAt").unwrap_or_else(|| autopilot_contracts::js::iso_from_ms(autopilot_contracts::js::now_ms() + 30.0 * 60_000.0)),
        account_id: autopilot_contracts::js::to_string(body.get("accountId")).unwrap_or_default(),
        plan_type: text("planType"),
        harness_id,
        billing: BillingMode::Subscription,
        billing_label: text("billingLabel").unwrap_or_else(|| "Subscription usage".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mint_urls_keep_a_proxy_prefix() {
        assert_eq!(broker_mint_url(Some("https://host/prefix"), "/api/broker/mint").as_deref(), Some("https://host/prefix/api/broker/mint"));
        assert_eq!(broker_mint_url(Some("http://127.0.0.1:3001"), "api/x").as_deref(), Some("http://127.0.0.1:3001/api/x"));
        assert_eq!(broker_mint_url(None, "/x"), None);
    }
}
