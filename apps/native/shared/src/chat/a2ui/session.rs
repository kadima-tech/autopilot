//! A conversation's A2UI state: every surface its agent messages created,
//! kept up to date as messages arrive, and what the renderer owes the agent.
//!
//! The session is rebuilt from the transcript, so surfaces survive a reload.
//! [`Session::sync`] is incremental: it applies only the messages it has not
//! seen, which keeps a user's edits in a surface's data model while the agent
//! streams more.

use super::catalog::{function_spec, Callers, BASIC_CATALOG_ID};
use super::data::pointer;
use super::functions::{eval, Ctx, EvalError};
use super::message::{self, check_function_call, Message};
use super::surface::{Report, Surface};
use super::transport::{self, Part};
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// A transcript entry's text, by its key.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    pub key: &'a str,
    pub text: &'a str,
}

/// Something the renderer must tell the agent, and the entry that caused it.
#[derive(Debug, Clone, PartialEq)]
pub struct Outbound {
    pub entry: String,
    pub message: Value,
}

#[derive(Default)]
pub struct Session {
    surfaces: HashMap<String, Surface>,
    /// IDs ever created; they cannot be reused, even after a delete.
    used: HashSet<String>,
    /// Entries applied, in order, and how many of their messages.
    seen: Vec<(String, usize)>,
    /// The entry whose message last touched each surface.
    touched_by: HashMap<String, String>,
    outbound: Vec<Outbound>,
    reported: HashSet<String>,
}

impl Session {
    pub fn surface(&self, id: &str) -> Option<&Surface> {
        self.surfaces.get(id)
    }

    pub fn surface_mut(&mut self, id: &str) -> Option<&mut Surface> {
        self.surfaces.get_mut(id)
    }

    /// Apply the messages of the entries not yet applied. Returns the IDs of
    /// the surfaces that changed (including deleted ones).
    pub fn sync<'a>(&mut self, entries: impl IntoIterator<Item = Entry<'a>>) -> Vec<String> {
        let entries: Vec<Entry> = entries
            .into_iter()
            .filter(|entry| entry.text.contains("```a2ui"))
            .collect();
        let known_in_order = self.seen.len() <= entries.len()
            && self.seen.iter().zip(&entries).all(|((key, _), entry)| key == entry.key);
        let mut changed = Vec::new();
        if !known_in_order {
            // An earlier entry appeared (older history loaded) or one went
            // away: start over from the transcript.
            changed.extend(self.surfaces.keys().cloned());
            self.surfaces.clear();
            self.used.clear();
            self.seen.clear();
            self.touched_by.clear();
            self.outbound.clear();
        }
        for (ix, entry) in entries.iter().enumerate() {
            let items: Vec<transport::Item> = transport::parts(entry.text)
                .into_iter()
                .flat_map(|part| match part {
                    Part::Block(block) => block.items,
                    Part::Markdown(_) => Vec::new(),
                })
                .collect();
            let done = self.seen.get(ix).map_or(0, |(_, n)| *n);
            if items.len() > done || ix >= self.seen.len() {
                for item in &items[done.min(items.len())..] {
                    self.apply(entry.key, item, &mut changed);
                }
            }
            match self.seen.get_mut(ix) {
                Some(seen) => seen.1 = items.len(),
                None => self.seen.push((entry.key.to_owned(), items.len())),
            }
        }
        changed.sort();
        changed.dedup();
        changed
    }

    fn tell(&mut self, entry: &str, message: Value) {
        self.outbound.push(Outbound {
            entry: entry.to_owned(),
            message,
        });
    }

    fn tell_once(&mut self, entry: &str, key: String, message: Value) {
        if self.reported.insert(key) {
            self.tell(entry, message);
        }
    }

    fn tell_reports(&mut self, entry: &str, surface: &str, reports: Vec<Report>) {
        for report in reports {
            let key = format!("{surface}\0{}\0{}\0{}", report.code, report.path, report.message);
            let message = message::surface_error(&report.code, surface, &report.path, &report.message);
            self.tell_once(entry, key, message);
        }
    }

    fn integrity(&mut self, entry: &str, surface: &str, why: &str, key: &str) {
        let message = message::surface_error("INTEGRITY_ERROR", surface, "", why);
        self.tell_once(entry, format!("{surface}\0INTEGRITY\0{key}\0{why}"), message);
    }

    fn apply(&mut self, entry: &str, item: &transport::Item, changed: &mut Vec<String>) {
        let value = match item {
            Ok(value) => value,
            // Not JSON: there is no surface to name in an error, so the block
            // simply shows as code in the transcript.
            Err(_) => return,
        };
        let message = match Message::parse(value) {
            Ok(message) => message,
            Err(violation) => {
                if let Some(surface) = guess_surface(value) {
                    let reports = vec![Report {
                        code: "VALIDATION_FAILED".into(),
                        path: violation.path,
                        message: violation.message,
                    }];
                    self.tell_reports(entry, &surface, reports);
                }
                return;
            }
        };
        if let Some(id) = message.surface_id() {
            self.touched_by.insert(id.to_owned(), entry.to_owned());
        }
        match message {
            Message::CreateSurface(create) => {
                let id = create.surface_id.clone();
                if self.used.contains(&id) {
                    self.integrity(entry, &id, "a surface with this surfaceId already exists; surfaceId must be unique for the conversation", "create");
                    return;
                }
                if create.catalog_id.as_deref().is_some_and(|c| c != BASIC_CATALOG_ID) {
                    let reports = vec![Report {
                        code: "VALIDATION_FAILED".into(),
                        path: "/createSurface/catalogId".into(),
                        message: "this renderer only supports the basic catalog".into(),
                    }];
                    self.tell_reports(entry, &id, reports);
                    return;
                }
                self.used.insert(id.clone());
                let mut surface = Surface::new(&id, create.catalog_id, create.send_data_model);
                // The initial data model goes first, so components bind to it.
                if let Some(data) = create.data_model {
                    surface.set_data(data);
                }
                let reports = surface.apply_components(&create.components, "/createSurface");
                self.surfaces.insert(id.clone(), surface);
                self.tell_reports(entry, &id, reports);
                changed.push(id);
            }
            Message::UpdateComponents { surface_id, components } => {
                let Some(surface) = self.surfaces.get_mut(&surface_id) else {
                    self.integrity(entry, &surface_id, "no surface with this surfaceId exists; send createSurface first", "update");
                    return;
                };
                let reports = surface.apply_components(&components, "/updateComponents");
                self.tell_reports(entry, &surface_id, reports);
                changed.push(surface_id);
            }
            Message::UpdateDataModel { surface_id, path, value } => {
                let Some(surface) = self.surfaces.get_mut(&surface_id) else {
                    self.integrity(entry, &surface_id, "no surface with this surfaceId exists; send createSurface first", "update");
                    return;
                };
                let reports = surface.apply_data(path.as_deref(), value, "/updateDataModel");
                self.tell_reports(entry, &surface_id, reports);
                changed.push(surface_id);
            }
            Message::DeleteSurface { surface_id } => {
                if self.surfaces.remove(&surface_id).is_none() {
                    self.integrity(entry, &surface_id, "no surface with this surfaceId exists", "delete");
                    return;
                }
                changed.push(surface_id);
            }
            Message::CallRendererFunction { surface_id, call_id, call } => {
                let result = self.run_function(surface_id.as_deref(), &call);
                self.tell(entry, message::function_response(&call_id, result.map_err(|e| (e.code, e.message))));
            }
            Message::AgentFunctionResponse { call_id } => {
                // This renderer never sends `callAgentFunction`: every function
                // of the catalog it declares runs here.
                let message = message::call_error("INVALID_FUNCTION_CALL", &call_id, "no function call is waiting for this response");
                self.tell_once(entry, format!("agentFunctionResponse\0{call_id}"), message);
            }
        }
    }

    /// `callRendererFunction`: the agent may only call what the catalog allows.
    fn run_function(&self, surface: Option<&str>, call: &Map<String, Value>) -> Result<Value, FunctionError> {
        let reject = |message: String| FunctionError { code: "INVALID_FUNCTION_CALL", message };
        let data;
        let data = match surface {
            Some(id) => {
                data = self.surfaces.get(id).ok_or_else(|| reject(format!("no surface `{id}` is active")))?.data();
                data
            }
            None => {
                data = &Value::Null;
                data
            }
        };
        check_function_call(call).map_err(|v| reject(format!("{} ({})", v.message, v.path)))?;
        let name = call.get("@call").and_then(Value::as_str).unwrap_or("");
        let spec = function_spec(name).ok_or_else(|| reject(format!("`{name}` is not registered")))?;
        if spec.callers == Callers::RendererOnly {
            return Err(reject(format!("Function '{name}' cannot be called by the agent (allowedCallers is rendererOnly).")));
        }
        if spec.requires_user_activation {
            return Err(reject(format!("Function '{name}' requires a user gesture.")));
        }
        let effects = RefCell::new(Vec::new());
        let empty = Value::Object(Map::new());
        let data = if data.is_null() { &empty } else { data };
        let cx = Ctx::new(data, &[], &[], false, &effects);
        let mut payload = call.clone();
        payload.remove("catalogId");
        eval(&Value::Object(payload), &cx).map_err(|e| FunctionError { code: e.code, message: e.message })
    }

    /// Report problems found while drawing a surface (an expression that
    /// failed). Each distinct problem is reported once.
    pub fn report_eval(&mut self, surface: &str, errors: &[EvalError]) {
        let entry = self.touched_by.get(surface).cloned().unwrap_or_default();
        for error in errors {
            let key = format!("{surface}\0{}\0{}", error.code, error.message);
            let message = message::surface_error(error.code, surface, "", &error.message);
            self.tell_once(&entry, key, message);
        }
    }

    /// Take the messages owed to the agent whose entry `keep` accepts; the
    /// rest are dropped as stale.
    pub fn drain_outbound(&mut self, keep: impl Fn(&str) -> bool) -> Vec<Value> {
        std::mem::take(&mut self.outbound)
            .into_iter()
            .filter(|o| keep(&o.entry))
            .map(|o| o.message)
            .collect()
    }

    pub fn has_outbound(&self) -> bool {
        !self.outbound.is_empty()
    }

    /// The `a2uiRendererDataModel` metadata for the surfaces that ask for it.
    pub fn data_model_metadata(&self) -> Option<Value> {
        let surfaces: Map<String, Value> = self
            .surfaces
            .values()
            .filter(|s| s.send_data_model)
            .map(|s| (s.id.clone(), s.data().clone()))
            .collect();
        (!surfaces.is_empty()).then(|| transport::data_model_metadata(surfaces))
    }

    /// The pointer of a data path, for messages.
    pub fn describe(tokens: &[String]) -> String {
        pointer(tokens)
    }
}

struct FunctionError {
    code: &'static str,
    message: String,
}

impl From<FunctionError> for (&'static str, String) {
    fn from(e: FunctionError) -> Self {
        (e.code, e.message)
    }
}

/// The `surfaceId` inside a malformed message, if it has one.
fn guess_surface(value: &Value) -> Option<String> {
    value
        .as_object()?
        .iter()
        .filter(|(k, _)| *k != "version")
        .find_map(|(_, body)| body.get("surfaceId")?.as_str().map(str::to_owned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn create(id: &str, extra: Value) -> String {
        let mut components = json!([{"id": "root", "component": "Column", "children": ["t"]},
            {"id": "t", "component": "Text", "text": {"@path": "/msg"}}]);
        if let Some(extra) = extra.as_array() {
            components.as_array_mut().unwrap().extend(extra.clone());
        }
        let message = json!({"version": "1.0", "createSurface": {"surfaceId": id, "catalogId": BASIC_CATALOG_ID,
            "components": components, "dataModel": {"msg": "hello"}}});
        format!("```a2ui\n{}\n```\n", Value::Array(vec![message]))
    }

    fn block(messages: Value) -> String {
        format!("```a2ui\n{messages}\n```\n")
    }

    fn entries(texts: &[(&str, String)]) -> Vec<Entry<'static>> {
        // Leak the test strings: simplest way to build `Entry`s of 'static text.
        texts
            .iter()
            .map(|(key, text)| Entry {
                key: Box::leak(key.to_string().into_boxed_str()),
                text: Box::leak(text.clone().into_boxed_str()),
            })
            .collect()
    }

    #[test]
    fn surfaces_are_created_updated_and_deleted_across_messages() {
        let mut session = Session::default();
        let changed = session.sync(entries(&[("a", create("s1", json!([])))]));
        assert_eq!(changed, ["s1"]);
        assert_eq!(session.surface("s1").unwrap().data(), &json!({"msg": "hello"}));

        let update = block(json!([{"version": "1.0", "updateDataModel": {"surfaceId": "s1", "path": "/msg", "value": "later"}}]));
        let both = entries(&[("a", create("s1", json!([]))), ("b", update)]);
        assert_eq!(session.sync(both.clone()), ["s1"]);
        assert_eq!(session.surface("s1").unwrap().data(), &json!({"msg": "later"}));
        // Syncing again applies nothing.
        assert!(session.sync(both).is_empty());

        let delete = block(json!([{"version": "1.0", "deleteSurface": {"surfaceId": "s1"}}]));
        let all = entries(&[("a", create("s1", json!([]))), ("b", block(json!([]))), ("c", delete)]);
        // `b` changed from an update to nothing: not a prefix, so it refolds.
        session.sync(all);
        assert!(session.surface("s1").is_none());
    }

    #[test]
    fn user_edits_survive_more_messages_and_streaming() {
        let mut session = Session::default();
        session.sync(entries(&[("a", create("s1", json!([])))]));
        session.surface_mut("s1").unwrap().write(&["msg".into()], json!("typed"));
        let update = block(json!([{"version": "1.0", "updateComponents": {"surfaceId": "s1",
            "components": [{"id": "extra", "component": "Text", "text": "more"}]}}]));
        session.sync(entries(&[("a", create("s1", json!([]))), ("b", update)]));
        assert_eq!(session.surface("s1").unwrap().data(), &json!({"msg": "typed"}));
    }

    #[test]
    fn jsonl_renders_progressively_while_the_fence_is_open() {
        let line1 = r#"{"version":"1.0","createSurface":{"surfaceId":"p","catalogId":"https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json"}}"#;
        let line2 = r#"{"version":"1.0","updateComponents":{"surfaceId":"p","components":[{"id":"root","component":"Text","text":"streamed"}]}}"#;
        let mut session = Session::default();
        let open = format!("```a2ui\n{line1}\n{}", &line2[..20]);
        assert_eq!(session.sync(entries(&[("a", open)])), ["p"]);
        assert!(session.surface("p").unwrap().resolve().root.is_none());
        let more = format!("```a2ui\n{line1}\n{line2}\n");
        assert_eq!(session.sync(entries(&[("a", more)])), ["p"]);
        assert!(session.surface("p").unwrap().resolve().root.is_some());
    }

    #[test]
    fn a_reused_surface_id_and_updates_to_nothing_are_integrity_errors() {
        let mut session = Session::default();
        let update = block(json!([{"version": "1.0", "updateDataModel": {"surfaceId": "ghost", "value": {}}}]));
        session.sync(entries(&[("a", create("s1", json!([]))), ("b", create("s1", json!([]))), ("c", update)]));
        let out = session.drain_outbound(|_| true);
        let codes: Vec<_> = out.iter().map(|m| m["error"]["code"].as_str().unwrap()).collect();
        assert_eq!(codes, ["INTEGRITY_ERROR", "INTEGRITY_ERROR"]);
        assert_eq!(out[0]["error"]["surfaceId"], "s1");
        assert!(out[0]["error"].get("path").is_none());
    }

    #[test]
    fn invalid_components_are_reported_with_their_path() {
        let bad = json!({"version": "1.0", "updateComponents": {"surfaceId": "s1",
            "components": [{"id": "x", "component": "Text", "text": 3}]}});
        let mut session = Session::default();
        session.sync(entries(&[("a", create("s1", json!([]))), ("b", block(json!([bad])))]));
        let out = session.drain_outbound(|_| true);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0]["error"],
            json!({"code": "VALIDATION_FAILED", "surfaceId": "s1", "path": "/updateComponents/components/0/text",
                "message": "must be a string, a data binding or a function call"})
        );
        // Stale entries are dropped, not sent.
        session.sync(entries(&[("a", create("s1", json!([]))), ("b", block(json!([bad]))), ("c", block(json!([])))]));
        assert!(session.drain_outbound(|entry| entry == "nope").is_empty());
    }

    #[test]
    fn agents_cannot_call_renderer_only_functions() {
        let call = |name: &str, surface: Option<&str>| {
            let mut body = json!({"functionCallId": "c1", "callFunction": {"@call": name, "catalogId": BASIC_CATALOG_ID, "args": {"value": true}}});
            if let Some(surface) = surface {
                body["surfaceId"] = json!(surface);
            }
            block(json!([{"version": "1.0", "callRendererFunction": body}]))
        };
        let mut session = Session::default();
        session.sync(entries(&[("a", call("not", None)), ("b", call("nope", None)), ("c", call("not", Some("missing")))]));
        let out = session.drain_outbound(|_| true);
        assert_eq!(out.len(), 3);
        for message in &out {
            assert_eq!(message["rendererFunctionResponse"]["functionCallId"], "c1");
            assert_eq!(message["rendererFunctionResponse"]["error"]["code"], "INVALID_FUNCTION_CALL");
        }
        assert!(out[0]["rendererFunctionResponse"]["error"]["message"].as_str().unwrap().contains("rendererOnly"));
    }

    #[test]
    fn eval_problems_are_reported_once() {
        let mut session = Session::default();
        session.sync(entries(&[("a", create("s1", json!([])))]));
        let error = EvalError { code: "EXPRESSION_ERROR", message: "bad".into() };
        session.report_eval("s1", &[error.clone()]);
        session.report_eval("s1", &[error]);
        let out = session.drain_outbound(|entry| entry == "a");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["error"]["code"], "EXPRESSION_ERROR");
    }

    #[test]
    fn send_data_model_exposes_the_model_as_metadata() {
        let message = json!([{"version": "1.0", "createSurface": {"surfaceId": "s1", "catalogId": BASIC_CATALOG_ID,
            "sendDataModel": true, "dataModel": {"a": 1}}}]);
        let mut session = Session::default();
        assert!(session.data_model_metadata().is_none());
        session.sync(entries(&[("a", block(message))]));
        assert_eq!(
            session.data_model_metadata().unwrap(),
            json!({"a2uiRendererDataModel": {"version": "1.0", "surfaces": {"s1": {"a": 1}}}})
        );
    }
}

/// A reply a real agent wrote from the `ui.a2ui` instructions (OpenCode, PM
/// prompt, asked for a choice card), and the way back: the user picks, presses
/// the button, and the chat sends the agent an `action`.
#[cfg(test)]
mod agent_reply {
    use super::*;
    use serde_json::json;

    const REPLY: &str = include_str!("fixtures/agent-reply.md");

    #[test]
    fn a_real_agent_reply_renders_and_its_action_goes_back() {
        let mut session = Session::default();
        let changed = session.sync([Entry { key: "a1", text: REPLY }]);
        assert_eq!(changed.len(), 1, "one surface is created");
        assert!(!session.has_outbound(), "nothing to report: {:?}", session.drain_outbound(|_| true));
        let id = changed[0].clone();
        assert!(matches!(transport::layout(REPLY).as_slice(), [transport::Piece::Surface(s)] if *s == id));

        let surface = session.surface_mut(&id).unwrap();
        let resolved = surface.resolve();
        assert!(resolved.root.is_some() && resolved.errors.is_empty(), "{:?}", resolved.errors);

        // Pressing before choosing is held back by the button's check.
        let button = "go";
        assert!(surface.activate(button, &[], &[], 0).message.is_none());
        surface.write(&["priority".to_string()], json!(["search"]));
        let activation = surface.activate(button, &[], &[], 0);
        let action = activation.message.expect("the button sends an action");
        assert_eq!(action["action"]["context"]["priority"], json!(["search"]));

        let text = transport::outbound("", &[action.clone()], None);
        assert_eq!(transport::visible_user_text(&text).as_deref(), action["action"]["userMessage"].as_str());
    }
}
