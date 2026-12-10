//! Response and request shapes every route shares.

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use autopilot_contracts::redaction::redact_credentials;
use serde::Serialize;
use serde_json::{json, Value};

/// The content type Fastify sends, so a client cannot tell which side answered.
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";

pub fn json_response(status: StatusCode, value: &impl Serialize) -> Response {
    match serde_json::to_vec(value) {
        Ok(bytes) => (status, [(header::CONTENT_TYPE, JSON_CONTENT_TYPE)], bytes).into_response(),
        Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, &format!("could not encode the response: {err}")),
    }
}

/// The client for this server's own requests to other services (a vendor's
/// token endpoint, an MCP server's authorization server).
pub fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| reqwest::Client::builder().build().expect("the HTTP client builds"));
    &CLIENT
}

pub fn ok(value: &impl Serialize) -> Response {
    json_response(StatusCode::OK, value)
}

/// `{ ok: false, error }`, the shape every API error has. A credential an
/// error happens to quote (a vendor's echo, a failed command line) never
/// leaves in it ([`redact_credentials`]).
pub fn error(status: StatusCode, message: &str) -> Response {
    json_response(status, &json!({ "ok": false, "error": redact_credentials(message, &[]) }))
}

/// Fastify's error body for a failure before or outside a handler (an
/// unparseable body, an uncaught throw): `{ statusCode, code?, error, message }`,
/// `error` being the status's reason phrase.
pub fn fastify_error(status: StatusCode, code: Option<&str>, message: &str) -> Value {
    let mut body = serde_json::Map::new();
    body.insert("statusCode".into(), json!(status.as_u16()));
    if let Some(code) = code {
        body.insert("code".into(), json!(code));
    }
    body.insert("error".into(), json!(status.canonical_reason().unwrap_or_default()));
    body.insert("message".into(), json!(message));
    Value::Object(body)
}

/// What Fastify answers for a route it does not have.
pub fn route_not_found(request: &Request) -> Response {
    let url = request.uri().path_and_query().map_or_else(|| request.uri().path().to_string(), |url| url.as_str().to_string());
    let message = format!("Route {}:{url} not found", request.method());
    json_response(StatusCode::NOT_FOUND, &json!({ "message": message, "error": "Not Found", "statusCode": 404 }))
}

/// What a built-in plugin's route answers while the plugin is turned off.
pub fn plugin_turned_off() -> Response {
    error(StatusCode::NOT_FOUND, "The plugin that serves this is turned off.")
}

/// A route's failure: a status and the message the caller sees.
#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>) -> ApiError {
        ApiError { status, message: message.into() }
    }
    pub fn bad_request(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, message)
    }
    pub fn not_found(message: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, message)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        error(self.status, &self.message)
    }
}

/// An unexpected failure is a 500 that names what went wrong, as Fastify's
/// default handler did, and is logged.
impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> ApiError {
        eprintln!("[server] database error: {}", redact_credentials(&err.to_string(), &[]));
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, err.to_string())
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(err: anyhow::Error) -> ApiError {
        eprintln!("[server] {}", redact_credentials(&format!("{err:#}"), &[]));
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{err:#}"))
    }
}

pub type ApiResult = Result<Response, ApiError>;

/// A refused write as the TypeScript routes report one: every failure becomes
/// a 400 carrying its message, and a database failure carries Postgres' own
/// message, which is what `err.message` was in Node.
pub fn refused(err: &anyhow::Error) -> ApiError {
    let message = match err.downcast_ref::<sqlx::Error>() {
        Some(sqlx::Error::Database(database)) => database.message().to_string(),
        _ => err.to_string(),
    };
    ApiError::bad_request(message)
}

/// `?projectId=`, trimmed; absent or blank is no project.
pub fn query_project_id(query: &std::collections::HashMap<String, String>) -> Option<String> {
    query.get("projectId").map(|value| autopilot_contracts::js::trim(value).to_string()).filter(|value| !value.is_empty())
}

/// A JSON request body, read leniently like the TypeScript routes read
/// `req.body`: no body is `null`, never an error; one that does not parse is
/// refused as Fastify refused it.
pub struct JsonBody(pub Value);

impl<S: Send + Sync> FromRequest<S> for JsonBody {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<JsonBody, Response> {
        let bytes = Bytes::from_request(request, state).await.map_err(IntoResponse::into_response)?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(JsonBody(Value::Null));
        }
        serde_json::from_slice(&bytes).map(JsonBody).map_err(|_| {
            let message = "Body is not valid JSON but content-type is set to 'application/json'";
            json_response(StatusCode::BAD_REQUEST, &fastify_error(StatusCode::BAD_REQUEST, Some("FST_ERR_CTP_INVALID_JSON_BODY"), message))
        })
    }
}

/// The body limit Fastify was configured with: attachments travel inline.
pub const BODY_LIMIT: usize = 24 * 1024 * 1024;
