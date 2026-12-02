//! The credential broker in Settings: its read, connecting, reconnecting and
//! revoking a subscription account, recording live billing evidence, and
//! sealing the vault key to the broker. `POST /api/broker/mint`, which
//! workers call to spend the refresh token, is still the TypeScript API's.

use autopilot_contracts::credential_broker::BrokerAccountView;
use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::domain::credential_broker::{self, SaveAccountInput};
use crate::http::{ok, ApiError, ApiResult, JsonBody};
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

/// Connected workers get the vault again after a connect, reconnect or revoke.
async fn push_vault(state: &AppState) {
    if let Some(hub) = &state.hub {
        hub.push_vault().await;
    }
}

async fn saved(state: &AppState, input: &SaveAccountInput) -> ApiResult {
    let account = credential_broker::save_account(&state.db, input).await?.map_err(ApiError::bad_request)?;
    push_vault(state).await;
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
        push_vault(&state).await;
    }
    changed(account)
}

async fn billing_evidence(State(state): State<AppState>, Path(id): Path<String>) -> ApiResult {
    changed(credential_broker::record_billing_evidence(&state.db, &id).await?)
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/broker/settings", get(settings))
        .route("/api/broker/vault-key", post(vault_key))
        .route("/api/broker/accounts", post(connect))
        .route("/api/broker/accounts/{id}/reconnect", post(reconnect))
        .route("/api/broker/accounts/{id}/revoke", post(revoke))
        .route("/api/broker/accounts/{id}/billing-evidence", post(billing_evidence))
}
