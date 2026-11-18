//! The Codex sign-in stored in `<CODEX_HOME>/auth.json`.

use std::path::Path;

use autopilot_worker_kit::json::{jwt_payload, read_json_file, text};
use autopilot_worker_kit::models::ModelProbe;
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct CodexAuth {
    pub access_token: Option<String>,
    pub account_id: Option<String>,
    pub api_key: Option<String>,
    /// Email or username from the stored ID token, for labelling the account.
    pub account: Option<String>,
}

/// Read `<dir>/auth.json`, through `probe` when one is given (tests), falling
/// back to the worker's `OPENAI_API_KEY` when asked and the file has none.
pub async fn read_codex_auth(dir: &Path, probe: Option<&dyn ModelProbe>, env_api_key_fallback: bool) -> CodexAuth {
    let file = dir.join("auth.json");
    let root = match probe {
        Some(probe) => probe.read_json(&file).await,
        None => read_json_file(&file).await,
    }
    .filter(Value::is_object);
    let tokens = root.as_ref().and_then(|root| root.get("tokens"));
    let claims = text(tokens.and_then(|t| t.get("id_token"))).and_then(|token| jwt_payload(&token)).map(Value::Object);
    let claim = |key: &str| text(claims.as_ref().and_then(|c| c.get(key)));
    let profile_email = text(claims.as_ref().and_then(|c| c.get("https://api.openai.com/profile")).and_then(|p| p.get("email")));
    CodexAuth {
        access_token: text(tokens.and_then(|t| t.get("access_token"))),
        account_id: text(tokens.and_then(|t| t.get("account_id"))),
        api_key: text(root.as_ref().and_then(|r| r.get("OPENAI_API_KEY")))
            .or_else(|| env_api_key_fallback.then(|| autopilot_worker_kit::env::var("OPENAI_API_KEY")).flatten()),
        account: claim("email").or_else(|| claim("preferred_username")).or(profile_email),
    }
}
