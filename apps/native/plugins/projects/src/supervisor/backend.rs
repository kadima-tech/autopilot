use autopilot_chat::{ChatBackend, Extras, Outcome, SendRequest};
use autopilot_shared::harness::RequestFields;
use autopilot_shared::api::{ApiClient, ApiError, ApiResult};
use autopilot_shared::chat::{ChatRef, ChatSurface, ChatView, ComposerSpec};
use autopilot_shared::stream::StreamMessage;
use autopilot_shared::supervisor::{self, Routing};
use std::sync::{Arc, Mutex};

pub struct Backend(pub Arc<Mutex<Routing>>);
impl ChatBackend for Backend {
    fn chat(&self) -> ChatRef {
        ChatRef {
            surface: ChatSurface::Supervisor,
            id: supervisor::ID.into(),
        }
    }
    fn composer(&self) -> ComposerSpec {
        supervisor::composer()
    }
    fn working(&self) -> &'static str {
        "Routing to the project manager…"
    }
    fn extras(&self, client: &ApiClient, _: &ChatView) -> ApiResult<Extras> {
        let overview = client.supervisor()?;
        let mut ids: Vec<_> = overview.projects.iter().map(|p| p.id.as_str()).collect();
        ids.sort_unstable();
        Ok(Extras {
            scope_key: Some(ids.join(",")),
            ..Default::default()
        })
    }
    fn send(&self, client: &ApiClient, request: &SendRequest) -> Outcome {
        let body = self
            .0
            .lock()
            .map_err(|_| "Routing is unavailable")?
            .request(&request.text, &request.request_key)?;
        match client.send_json("POST", "/api/supervisor/messages", body) {
            Ok(_) => {
                self.0
                    .lock()
                    .map_err(|_| "Routing is unavailable")?
                    .settled();
                Ok(None)
            }
            Err(error) => {
                // A 4xx is a definite refusal; a timeout, decode failure or 5xx
                // is uncertain. Keep its request key and destination frozen.
                if matches!(
                    error,
                    ApiError::Status {
                        status: 400 | 401 | 403 | 404 | 422,
                        ..
                    } | ApiError::Unauthorized { .. }
                ) {
                    self.0
                        .lock()
                        .map_err(|_| "Routing is unavailable")?
                        .settled();
                }
                Err(error.message())
            }
        }
    }
    fn stop(&self, client: &ApiClient) -> Outcome {
        client
            .send_json("POST", "/api/supervisor/stop", serde_json::json!({}))
            .map(|_| None)
            .map_err(|error| error.message())
    }
    fn decide(&self, _: &ApiClient, _: &str, _: &str, _: &RequestFields) -> Outcome {
        Err("Use the originating project's existing approval controls.".into())
    }
    fn local(&self, target: &str, decision: &str) -> bool {
        decision == "reply" && supervisor::parse_reply_target(target).is_some()
    }
    fn changed(&self, message: &StreamMessage) -> bool {
        matches!(message, StreamMessage::Chat { surface, id, .. } if surface == "supervisor" && id == supervisor::ID)
    }
}
