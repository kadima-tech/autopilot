//! The envelope messages of A2UI v1.0: the agent-to-renderer messages this
//! renderer parses, and the renderer-to-agent messages it builds.
//!
//! Schemas: `agent_to_renderer.json` and `renderer_to_agent.json`. Component
//! payloads are validated separately against the catalog
//! ([`catalog::check_component`](super::catalog::check_component)), so one
//! bad component does not drop the rest of its message.

use super::catalog::{check_call, check_kind, Kind, Violation, BASIC_CATALOG_ID};
use super::data::escape;
use super::functions::Moment;
use serde_json::{json, Map, Value};

pub const VERSION: &str = "1.0";

/// A parsed agent-to-renderer message.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    CreateSurface(CreateSurface),
    UpdateComponents {
        surface_id: String,
        components: Vec<Value>,
    },
    UpdateDataModel {
        surface_id: String,
        path: Option<String>,
        value: Value,
    },
    DeleteSurface {
        surface_id: String,
    },
    CallRendererFunction {
        surface_id: Option<String>,
        call_id: String,
        call: Map<String, Value>,
    },
    AgentFunctionResponse {
        call_id: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateSurface {
    pub surface_id: String,
    pub catalog_id: Option<String>,
    pub send_data_model: bool,
    pub components: Vec<Value>,
    pub data_model: Option<Value>,
}

impl Message {
    /// Parse and validate one envelope message. The error path is a JSON
    /// Pointer into the message.
    pub fn parse(value: &Value) -> Result<Self, Violation> {
        let map = value
            .as_object()
            .ok_or_else(|| Violation::new("", "a message must be a JSON object"))?;
        if map.get("version").and_then(Value::as_str) != Some(VERSION) {
            return Err(Violation::new("/version", format!("`version` must be \"{VERSION}\"")));
        }
        let mut keys = map.keys().filter(|k| *k != "version");
        let (Some(kind), None) = (keys.next(), keys.next()) else {
            return Err(Violation::new("", "a message has `version` and exactly one message key"));
        };
        let body = &map[kind];
        match kind.as_str() {
            "createSurface" => create_surface(body).map(Self::CreateSurface),
            "updateComponents" => {
                let map = payload(body, &["surfaceId", "components"], kind)?;
                Ok(Self::UpdateComponents {
                    surface_id: surface_id(map, kind)?,
                    components: components(map.get("components"), kind, true)?,
                })
            }
            "updateDataModel" => {
                let map = payload(body, &["surfaceId", "path", "value"], kind)?;
                let path = match map.get("path") {
                    None => None,
                    Some(Value::String(path)) => Some(path.clone()),
                    Some(_) => return Err(Violation::new(format!("/{kind}/path"), "`path` must be a string")),
                };
                let value = map
                    .get("value")
                    .cloned()
                    .ok_or_else(|| Violation::new(format!("/{kind}/value"), "`value` is required; use null to delete"))?;
                Ok(Self::UpdateDataModel {
                    surface_id: surface_id(map, kind)?,
                    path,
                    value,
                })
            }
            "deleteSurface" => {
                let map = payload(body, &["surfaceId"], kind)?;
                Ok(Self::DeleteSurface {
                    surface_id: surface_id(map, kind)?,
                })
            }
            "callRendererFunction" => {
                let map = payload(body, &["surfaceId", "functionCallId", "callFunction"], kind)?;
                let call_id = map
                    .get("functionCallId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Violation::new(format!("/{kind}/functionCallId"), "`functionCallId` is required"))?
                    .to_owned();
                let surface_id = match map.get("surfaceId") {
                    None => None,
                    Some(Value::String(id)) => Some(id.clone()),
                    Some(_) => return Err(Violation::new(format!("/{kind}/surfaceId"), "`surfaceId` must be a string")),
                };
                let call = map
                    .get("callFunction")
                    .and_then(Value::as_object)
                    .ok_or_else(|| Violation::new(format!("/{kind}/callFunction"), "`callFunction` is required"))?;
                if !call.get("catalogId").is_some_and(Value::is_string) {
                    return Err(Violation::new(
                        format!("/{kind}/callFunction/catalogId"),
                        "`catalogId` is required on callRendererFunction",
                    ));
                }
                Ok(Self::CallRendererFunction {
                    surface_id,
                    call_id,
                    call: call.clone(),
                })
            }
            "agentFunctionResponse" => {
                let map = body
                    .as_object()
                    .ok_or_else(|| Violation::new(format!("/{kind}"), "`agentFunctionResponse` must be an object"))?;
                let call_id = map
                    .get("functionCallId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Violation::new(format!("/{kind}/functionCallId"), "`functionCallId` is required"))?
                    .to_owned();
                if map.contains_key("value") == map.contains_key("error") {
                    return Err(Violation::new(format!("/{kind}"), "exactly one of `value` or `error` is required"));
                }
                Ok(Self::AgentFunctionResponse { call_id })
            }
            other => Err(Violation::new("", format!("`{other}` is not an agent-to-renderer message"))),
        }
    }

    /// The surface a message is about, when it names one.
    pub fn surface_id(&self) -> Option<&str> {
        match self {
            Self::CreateSurface(c) => Some(&c.surface_id),
            Self::UpdateComponents { surface_id, .. }
            | Self::UpdateDataModel { surface_id, .. }
            | Self::DeleteSurface { surface_id } => Some(surface_id),
            Self::CallRendererFunction { surface_id, .. } => surface_id.as_deref(),
            Self::AgentFunctionResponse { .. } => None,
        }
    }
}

/// The body object of `kind`, with only `allowed` keys.
fn payload<'a>(body: &'a Value, allowed: &[&str], kind: &str) -> Result<&'a Map<String, Value>, Violation> {
    let map = body
        .as_object()
        .ok_or_else(|| Violation::new(format!("/{kind}"), format!("`{kind}` must be an object")))?;
    match map.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(extra) => Err(Violation::new(format!("/{kind}/{}", escape(extra)), format!("`{extra}` is not allowed in {kind}"))),
        None => Ok(map),
    }
}

fn surface_id(map: &Map<String, Value>, kind: &str) -> Result<String, Violation> {
    match map.get("surfaceId").and_then(Value::as_str) {
        Some(id) if !id.is_empty() => Ok(id.to_owned()),
        _ => Err(Violation::new(format!("/{kind}/surfaceId"), "`surfaceId` is required")),
    }
}

/// The component list (not yet validated against the catalog).
fn components(value: Option<&Value>, kind: &str, required: bool) -> Result<Vec<Value>, Violation> {
    match value {
        None if !required => Ok(Vec::new()),
        Some(Value::Array(items)) if !items.is_empty() => Ok(items.clone()),
        _ => Err(Violation::new(format!("/{kind}/components"), "`components` must be a non-empty array")),
    }
}

fn create_surface(body: &Value) -> Result<CreateSurface, Violation> {
    let kind = "createSurface";
    let map = payload(
        body,
        &["surfaceId", "catalogId", "sendDataModel", "components", "dataModel", "metadata"],
        kind,
    )?;
    let catalog_id = match map.get("catalogId") {
        None => None,
        Some(Value::String(id)) => Some(id.clone()),
        Some(_) => return Err(Violation::new("/createSurface/catalogId", "`catalogId` must be a string")),
    };
    let send_data_model = match map.get("sendDataModel") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(Violation::new("/createSurface/sendDataModel", "`sendDataModel` must be a boolean")),
    };
    let data_model = match map.get("dataModel") {
        None => None,
        Some(value @ Value::Object(_)) => Some(value.clone()),
        Some(_) => return Err(Violation::new("/createSurface/dataModel", "`dataModel` must be an object")),
    };
    if let Some(metadata) = map.get("metadata") {
        check_metadata(metadata).map_err(|v| v.under("metadata").under(kind))?;
    }
    Ok(CreateSurface {
        surface_id: surface_id(map, kind)?,
        catalog_id,
        send_data_model,
        components: components(map.get("components"), kind, false)?,
        data_model,
    })
}

fn check_metadata(value: &Value) -> Result<(), Violation> {
    let map = value
        .as_object()
        .ok_or_else(|| Violation::new("", "`metadata` must be an object"))?;
    if let Some(extra) = map.keys().find(|k| *k != "extensions") {
        return Err(Violation::new(format!("/{extra}"), "only `extensions` is allowed"));
    }
    match map.get("extensions") {
        Some(Value::Object(ext)) if ext.keys().all(|k| super::catalog::is_identifier(k)) => Ok(()),
        Some(_) => Err(Violation::new("/extensions", "`extensions` is an object keyed by identifiers")),
        None => Ok(()),
    }
}

/// Whether a `callRendererFunction`'s call is well formed, and which
/// function it names.
pub fn check_function_call(call: &Map<String, Value>) -> Result<(), Violation> {
    if call.get("catalogId").and_then(Value::as_str) != Some(BASIC_CATALOG_ID) {
        return Err(Violation::new("/catalogId", "unknown catalog"));
    }
    check_call(call)?;
    if let Some(args) = call.get("args") {
        check_kind(args, Kind::Any)?;
    }
    Ok(())
}

// ---- renderer to agent ---------------------------------------------------------

fn envelope(key: &str, body: Value) -> Value {
    let mut map = Map::new();
    map.insert("version".into(), json!(VERSION));
    map.insert(key.into(), body);
    Value::Object(map)
}

/// ISO 8601 UTC, to the second.
pub fn timestamp(millis: i64) -> String {
    let m = Moment::from_millis(millis);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        m.year, m.month, m.day, m.hour, m.minute, m.second
    )
}

/// An `action`: the user used a component that dispatches an event.
pub fn action(
    name: &str,
    user_message: Option<&str>,
    surface_id: &str,
    source_component_id: &str,
    millis: i64,
    context: Map<String, Value>,
) -> Value {
    let mut body = Map::new();
    body.insert("name".into(), json!(name));
    if let Some(message) = user_message.filter(|m| !m.is_empty()) {
        body.insert("userMessage".into(), json!(message));
    }
    body.insert("surfaceId".into(), json!(surface_id));
    body.insert("sourceComponentId".into(), json!(source_component_id));
    body.insert("timestamp".into(), json!(timestamp(millis)));
    body.insert("context".into(), Value::Object(context));
    envelope("action", Value::Object(body))
}

/// Codes whose errors name a path (`VALIDATION_FAILED`, `UNALLOWED_PARENT`,
/// `UNALLOWED_CHILD`).
const PATHED: [&str; 3] = ["VALIDATION_FAILED", "UNALLOWED_PARENT", "UNALLOWED_CHILD"];

/// A surface-level `error`. Validation codes carry the failing `path`.
pub fn surface_error(code: &str, surface_id: &str, path: &str, message: &str) -> Value {
    let mut body = Map::new();
    body.insert("code".into(), json!(code));
    body.insert("surfaceId".into(), json!(surface_id));
    if PATHED.contains(&code) {
        body.insert("path".into(), json!(path));
    }
    body.insert("message".into(), json!(message));
    envelope("error", Value::Object(body))
}

/// An `error` about a function invocation (it names `functionCallId`, not a surface).
pub fn call_error(code: &str, call_id: &str, message: &str) -> Value {
    envelope(
        "error",
        json!({"code": code, "functionCallId": call_id, "message": message}),
    )
}

/// The `rendererFunctionResponse` to a `callRendererFunction`.
pub fn function_response(call_id: &str, result: Result<Value, (&str, String)>) -> Value {
    let body = match result {
        Ok(value) => json!({"functionCallId": call_id, "value": value}),
        Err((code, message)) => json!({"functionCallId": call_id, "error": {"code": code, "message": message}}),
    };
    envelope("rendererFunctionResponse", body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(value: Value) -> Result<Message, Violation> {
        Message::parse(&value)
    }

    #[test]
    fn parses_every_agent_message() {
        let create = parse(json!({"version": "1.0", "createSurface": {
            "surfaceId": "s", "catalogId": BASIC_CATALOG_ID, "sendDataModel": true,
            "components": [{"id": "root", "component": "Text", "text": "hi"}], "dataModel": {"a": 1}}}))
        .unwrap();
        let Message::CreateSurface(create) = create else { panic!() };
        assert!(create.send_data_model && create.components.len() == 1 && create.data_model.is_some());

        assert!(matches!(
            parse(json!({"version": "1.0", "updateComponents": {"surfaceId": "s", "components": [{}]}})),
            Ok(Message::UpdateComponents { .. })
        ));
        assert!(matches!(
            parse(json!({"version": "1.0", "updateDataModel": {"surfaceId": "s", "path": "/a", "value": null}})),
            Ok(Message::UpdateDataModel { value: Value::Null, .. })
        ));
        assert!(matches!(
            parse(json!({"version": "1.0", "deleteSurface": {"surfaceId": "s"}})),
            Ok(Message::DeleteSurface { .. })
        ));
        assert!(matches!(
            parse(json!({"version": "1.0", "callRendererFunction": {"functionCallId": "c",
                "callFunction": {"@call": "not", "catalogId": BASIC_CATALOG_ID}}})),
            Ok(Message::CallRendererFunction { .. })
        ));
        assert!(matches!(
            parse(json!({"version": "1.0", "agentFunctionResponse": {"functionCallId": "c", "value": 1}})),
            Ok(Message::AgentFunctionResponse { .. })
        ));
    }

    #[test]
    fn rejects_malformed_envelopes_with_a_path() {
        let cases = [
            (json!([1]), ""),
            (json!({"createSurface": {"surfaceId": "s"}}), "/version"),
            (json!({"version": "0.9", "createSurface": {"surfaceId": "s"}}), "/version"),
            (json!({"version": "1.0"}), ""),
            (json!({"version": "1.0", "createSurface": {"surfaceId": "s"}, "deleteSurface": {"surfaceId": "s"}}), ""),
            (json!({"version": "1.0", "createSurface": {"surfaceId": "s", "theme": {}}}), "/createSurface/theme"),
            (json!({"version": "1.0", "createSurface": {}}), "/createSurface/surfaceId"),
            (json!({"version": "1.0", "createSurface": {"surfaceId": "s", "components": []}}), "/createSurface/components"),
            (json!({"version": "1.0", "updateComponents": {"surfaceId": "s"}}), "/updateComponents/components"),
            (json!({"version": "1.0", "updateDataModel": {"surfaceId": "s"}}), "/updateDataModel/value"),
            (json!({"version": "1.0", "callRendererFunction": {"functionCallId": "c", "callFunction": {"@call": "x"}}}), "/callRendererFunction/callFunction/catalogId"),
            (json!({"version": "1.0", "surpriseMessage": {}}), ""),
            (json!({"version": "1.0", "createSurface": {"surfaceId": "s", "metadata": {"extensions": {"bad-key": 1}}}}), "/createSurface/metadata/extensions"),
        ];
        for (value, path) in cases {
            let violation = parse(value.clone()).expect_err(&value.to_string());
            assert_eq!(violation.path, path, "{value}: {}", violation.message);
        }
    }

    #[test]
    fn builds_renderer_messages_that_match_the_schema() {
        let mut context = Map::new();
        context.insert("email".into(), json!("ada@example.com"));
        let action = action("submit_form", Some("Submitted"), "s", "btn", 1_780_390_643_000, context);
        assert_eq!(
            action,
            json!({"version": "1.0", "action": {"name": "submit_form", "userMessage": "Submitted",
                "surfaceId": "s", "sourceComponentId": "btn", "timestamp": "2026-06-02T08:57:23Z",
                "context": {"email": "ada@example.com"}}})
        );
        let no_message = super::action("go", None, "s", "b", 0, Map::new());
        assert!(no_message["action"].get("userMessage").is_none());

        assert_eq!(
            surface_error("VALIDATION_FAILED", "s", "/components/0/text", "bad"),
            json!({"version": "1.0", "error": {"code": "VALIDATION_FAILED", "surfaceId": "s", "path": "/components/0/text", "message": "bad"}})
        );
        // A generic error has no `path`, and names a surface or a call, never both.
        let generic = surface_error("EXPRESSION_ERROR", "s", "/ignored", "boom");
        assert!(generic["error"].get("path").is_none() && generic["error"].get("functionCallId").is_none());
        assert!(call_error("INVALID_FUNCTION_CALL", "c1", "no")["error"].get("surfaceId").is_none());
        assert_eq!(
            function_response("c1", Err(("INVALID_FUNCTION_CALL", "no".into())))["rendererFunctionResponse"]["error"]["code"],
            "INVALID_FUNCTION_CALL"
        );
        assert_eq!(function_response("c1", Ok(Value::Null))["rendererFunctionResponse"]["value"], Value::Null);
    }
}
