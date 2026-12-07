//! The credential broker: its Settings read, connecting, reconnecting and
//! revoking a subscription account, recording live billing evidence, sealing
//! the vault key to the broker, and the mint endpoint workers call.

use autopilot_contracts::credential_broker::BrokerAccountView;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::credential_broker::{self, SaveAccountInput};
use crate::http::{json_response, ok, ApiError, ApiResult, JsonBody};
use crate::state::AppState;

const UNKNOWN: &str = "Unknown subscription account";

async fn settings(State(state): State<AppState>) -> ApiResult {
    Ok(ok(&credential_broker::settings(&state.db).await?))
}

fn field(body: &Value, key: &str) -> Value {
    body.get(key).cloned().unwrap_or(Value::Null)
}

async fn vault_key(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let fingerprint = credential_broker::save_vault_key(&state.db, &field(&body, "envelope"), &field(&body, "fingerprint")).await?.map_err(ApiError::bad_request)?;
    Ok(ok(&json!({ "ok": true, "fingerprint": fingerprint })))
}

async fn saved(state: &AppState, input: &SaveAccountInput) -> ApiResult {
    let account = credential_broker::save_account(&state.db, input).await?.map_err(ApiError::bad_request)?;
    state.push_vault().await;
    Ok(ok(&json!({ "ok": true, "account": account })))
}

async fn connect(State(state): State<AppState>, JsonBody(body): JsonBody) -> ApiResult {
    let input = SaveAccountInput {
        harness_id: field(&body, "harnessId"),
        display_name: field(&body, "displayName"),
        account_id: field(&body, "accountId"),
        plan_type: field(&body, "planType"),
        profile_id: field(&body, "profileId"),
        ciphertext: field(&body, "ciphertext"),
        token_endpoint: field(&body, "tokenEndpoint"),
        client_id: field(&body, "clientId"),
        oauth_scope: field(&body, "oauthScope"),
    };
    saved(&state, &input).await
}

/// A reconnect keeps the same row; the id is the stable identity.
async fn reconnect(State(state): State<AppState>, Path(id): Path<String>, JsonBody(body): JsonBody) -> ApiResult {
    let input = credential_broker::reconnect_input(&state.db, &id, &body).await?.ok_or_else(|| ApiError::not_found(UNKNOWN))?;
    saved(&state, &input).await
}

fn changed(account: Option<BrokerAccountView>) -> ApiResult {
    let account = account.ok_or_else(|| ApiError::not_found(UNKNOWN))?;
    Ok(ok(&json!({ "ok": true, "account": account })))
}

async fn revoke(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    let account = credential_broker::revoke_account(&state.db, &id).await?;
    if account.is_some() {
        state.push_vault().await;
    }
    changed(account)
}

async fn billing_evidence(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    changed(credential_broker::record_billing_evidence(&state.db, &id).await?)
}

/// Public at the auth layer: the bearer capability minted for one lease is the
/// authority, since a harness's helper runs without an operator session.
async fn mint(State(state): State<AppState>, headers: HeaderMap, JsonBody(body): JsonBody) -> ApiResult {
    let header = headers.get("authorization").and_then(|value| value.to_str().ok()).unwrap_or_default();
    let token = match header.strip_prefix("Bearer ") {
        Some(token) => token.to_string(),
        None => body.get("token").and_then(Value::as_str).unwrap_or_default().to_string(),
    };
    let force_refresh = body.get("forceRefresh") == Some(&Value::Bool(true));
    match credential_broker::mint_broker_token(&state.db, &token, force_refresh).await? {
        Ok(token) => {
            let mut answer = json!({ "ok": true });
            if let (Value::Object(answer), Value::Object(token)) = (&mut answer, serde_json::to_value(&token).map_err(anyhow::Error::from)?) {
                answer.extend(token);
            }
            Ok(ok(&answer))
        }
        Err(refusal) => {
            let status = match refusal.code {
                "capability_invalid" => StatusCode::UNAUTHORIZED,
                "broker_unavailable" => StatusCode::SERVICE_UNAVAILABLE,
                "account_needs_reconnect" | "account_revoked" => StatusCode::CONFLICT,
                _ => StatusCode::BAD_REQUEST,
            };
            Ok(json_response(status, &json!({ "ok": false, "code": refusal.code, "error": refusal.error })))
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/broker/settings", get(settings))
        .route("/api/broker/mint", post(mint))
        .route("/api/broker/vault-key", post(vault_key))
        .route("/api/broker/accounts", post(connect))
        .route("/api/broker/accounts/{id}/reconnect", post(reconnect))
        .route("/api/broker/accounts/{id}/revoke", post(revoke))
        .route("/api/broker/accounts/{id}/billing-evidence", post(billing_evidence))
}
