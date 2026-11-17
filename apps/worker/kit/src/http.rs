//! JSON over HTTP for the probes and the broker.

use std::time::Duration;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct FetchJsonResult {
    /// 0 when no response arrived.
    pub status: u16,
    pub body: Value,
    pub retry_after: Option<String>,
    pub error: Option<String>,
}

/// The worker's HTTP client: rustls with the OS trust store.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder().user_agent(concat!("autopilot-worker/", env!("CARGO_PKG_VERSION"))).build().unwrap_or_default()
    });
    &CLIENT
}

/// GET a JSON endpoint. Never fails: failures come back in `error`.
/// `sanitize_network_errors` reports transport failures generically, since
/// their messages can echo request details.
pub async fn fetch_json(url: &str, headers: &[(String, String)], timeout: Duration, sanitize_network_errors: bool) -> FetchJsonResult {
    let mut request = client().get(url).timeout(timeout);
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(err) => {
            let error = if err.is_timeout() {
                format!("request timed out after {}ms", timeout.as_millis())
            } else if sanitize_network_errors {
                "network request failed".to_owned()
            } else {
                err.to_string()
            };
            return FetchJsonResult { status: 0, body: Value::Null, retry_after: None, error: Some(error) };
        }
    };
    let status = response.status();
    let retry_after = response.headers().get("retry-after").and_then(|value| value.to_str().ok()).map(str::to_owned);
    let raw = response.text().await.unwrap_or_default();
    let body = if raw.is_empty() { Value::Null } else { serde_json::from_str(&raw).unwrap_or(Value::Null) };
    if !status.is_success() {
        return FetchJsonResult { status: status.as_u16(), body, retry_after, error: Some(format!("HTTP {}", status.as_u16())) };
    }
    FetchJsonResult { status: status.as_u16(), body, retry_after: None, error: None }
}
