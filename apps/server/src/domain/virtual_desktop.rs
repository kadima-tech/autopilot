//! A run's virtual desktop with `AUTOPILOT_WORKER_HUB=rust`: the agent's
//! `autopilot desktop <op>` and the user's viewer of a workstream's kept
//! desktop. Port of `desktopTool` and `workstreamDesktop` in
//! `apps/api/src/domain/virtual-desktop.ts`.
//!
//! The control plane only relays: it checks the project's setting, then this
//! server's hub sends `desktop.exec` to the worker the run is on, which owns
//! the virtual machine. With `typescript` the TypeScript hub holds that
//! socket, so the routes are forwarded and the TypeScript module answers;
//! the run brief (`desktopPrompt`) is `desktop_prompt` here.

use autopilot_contracts::js;
use autopilot_contracts::virtual_desktop::{is_viewer_op, is_virtual_desktop_op, project_virtual_desktop, DesktopKind, MACOS_GUEST_LIMIT, VIRTUAL_DESKTOP_OPS};
use base64::Engine;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::domain::agent_tools::{Refusal, ToolAnswer};
use crate::domain::app_settings::effective_configuration;
use crate::domain::worker_hub::{DesktopRequest, WorkerHub};

const MINUTE: u64 = 60_000;

/// `Number(value)` for what a JSON body can hold.
fn js_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        Value::String(text) => {
            let text = js::trim(text);
            if text.is_empty() { 0.0 } else { text.parse().unwrap_or(f64::NAN) }
        }
        Value::Array(items) if items.is_empty() => 0.0,
        Value::Array(items) if items.len() == 1 => js_number(&Value::String(js::to_string(items.first()).unwrap_or_default())),
        _ => f64::NAN,
    }
}

/// How long each operation may take on the worker.
fn op_timeout(op: &str, body: &Map<String, Value>) -> u64 {
    match op {
        "start" => 15 * MINUTE,
        "open" => 5 * MINUTE,
        "exec" => {
            let seconds = body.get("timeoutSeconds").filter(|value| !value.is_null()).map_or(120.0, js_number);
            let seconds = if seconds.is_finite() { seconds } else { 120.0 };
            (seconds.clamp(1.0, 30.0 * 60.0) * 1000.0).round() as u64
        }
        _ => 2 * MINUTE,
    }
}

/// The arguments an operation takes; anything else is dropped before it reaches the worker.
fn op_args(op: &str) -> &'static [&'static str] {
    match op {
        "click" => &["x", "y", "button", "double"],
        "type" => &["text"],
        "key" => &["key"],
        "exec" => &["command"],
        "open" => &["path", "args"],
        _ => &[],
    }
}

async fn project_setting(db: &PgPool, configuration: Option<Value>) -> sqlx::Result<autopilot_contracts::virtual_desktop::VirtualDesktopSetting> {
    let effective = effective_configuration(db, configuration.as_ref().unwrap_or(&Value::Null)).await?;
    Ok(project_virtual_desktop(&Value::Object(effective)))
}

/// Who is asking: the run and the computer it is on.
pub struct DesktopCaller<'a> {
    pub project_id: &'a str,
    pub run_id: &'a str,
    pub runtime_id: Option<&'a str>,
}

/// `desktopTool`: one operation of the agent's `autopilot desktop`.
pub async fn desktop_tool(db: &PgPool, hub: &WorkerHub, caller: DesktopCaller<'_>, op: &str, body: &Map<String, Value>) -> sqlx::Result<ToolAnswer> {
    if is_viewer_op(op) || !is_virtual_desktop_op(op) {
        return Ok(Err(Refusal::new(format!("Unknown desktop operation: {op}. Use {}.", VIRTUAL_DESKTOP_OPS.join(", ")))));
    }
    let configuration: Option<Value> =
        sqlx::query_scalar("select configuration from projects where id = $1").bind(caller.project_id).fetch_optional(db).await?.flatten();
    let setting = project_setting(db, configuration).await?;
    // Turning it off applies at once; the worker still deletes a running desktop when the run ends.
    if !setting.enabled && op != "stop" && op != "status" {
        return Ok(Err(Refusal::new("The virtual desktop is turned off for this project. The user turns it on in the project's settings.")));
    }
    let Some(runtime_id) = caller.runtime_id else {
        return Ok(Err(Refusal::new("This run is not on a computer, so it has no virtual desktop.")));
    };
    let args: Map<String, Value> = op_args(op).iter().filter_map(|key| body.get(*key).map(|value| (key.to_string(), value.clone()))).collect();
    let answer = hub
        .desktop_exec(DesktopRequest {
            runtime_id,
            run_id: caller.run_id,
            workstream_id: "",
            op,
            kind: setting.kind.as_str(),
            image: &setting.image,
            args: Value::Object(args),
            timeout_ms: op_timeout(op, body),
        })
        .await;
    if !answer.ok {
        return Ok(Err(Refusal::new(answer.detail)));
    }
    let mut result = json!({ "detail": answer.detail, "output": answer.output.unwrap_or_else(|| answer.detail.clone()) });
    if let Some(screenshot) = answer.screenshot {
        result["screenshot"] = screenshot;
    }
    if let Some(code) = answer.exit_code {
        result["exitCode"] = code;
    }
    Ok(Ok(result))
}

/// What the user's viewer sends over HTTP.
#[derive(Clone, Copy, PartialEq)]
pub enum ViewerRequest {
    State,
    Resume,
    Suspend,
    Frame,
    Input,
}

impl ViewerRequest {
    fn op(self) -> &'static str {
        match self {
            ViewerRequest::State => "state",
            ViewerRequest::Resume => "resume",
            ViewerRequest::Suspend => "suspend",
            ViewerRequest::Frame => "frame",
            ViewerRequest::Input => "input",
        }
    }

    /// Opening a suspended machine is the slow one.
    fn timeout_ms(self) -> u64 {
        match self {
            ViewerRequest::State => 20_000,
            ViewerRequest::Resume => 3 * MINUTE,
            ViewerRequest::Suspend => 2 * MINUTE,
            ViewerRequest::Frame | ViewerRequest::Input => 30_000,
        }
    }
}

/// What the viewer gets back.
pub enum ViewerAnswer {
    State { state: String, detail: String },
    Frame(Vec<u8>),
    Refused { status: u16, error: String },
}

/// The pointer and key events one `input` request may carry, as the viewer sends them.
fn viewer_events(body: &Map<String, Value>) -> Option<Vec<Value>> {
    let events = body.get("events")?.as_array()?;
    if events.is_empty() || events.len() > 200 {
        return None;
    }
    let known = |event: &Value| {
        event.is_object() && ["pointer", "scroll", "key", "text"].contains(&js::to_string(event.get("type")).unwrap_or_else(|| "undefined".into()).as_str())
    };
    events.iter().all(known).then(|| events.clone())
}

/// `workstreamDesktop`: the user's view of a workstream's kept virtual desktop.
/// The worker that kept it holds the screen's address and password; the
/// client only ever talks to this authenticated API.
pub async fn workstream_desktop(db: &PgPool, hub: &WorkerHub, workstream_id: &str, request: ViewerRequest, body: &Map<String, Value>) -> sqlx::Result<ViewerAnswer> {
    let row = sqlx::query(
        "select p.configuration,
                (select r.runtime_id from runs r where r.workstream_id = w.id and r.runtime_id is not null order by r.created_at desc limit 1) as runtime_id
           from workstreams w join projects p on p.id = w.project_id where w.id = $1",
    )
    .bind(workstream_id)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else { return Ok(ViewerAnswer::Refused { status: 404, error: "Unknown workstream".into() }) };
    let setting = project_setting(db, row.try_get("configuration")?).await?;
    let unavailable = |detail: String| {
        if request == ViewerRequest::State {
            ViewerAnswer::State { state: "unavailable".into(), detail }
        } else {
            ViewerAnswer::Refused { status: 409, error: detail }
        }
    };
    let Some(runtime_id) = row.try_get::<Option<String>, _>("runtime_id")? else {
        let detail = "No run has used a virtual desktop in this workstream.".to_string();
        return Ok(if request == ViewerRequest::State { ViewerAnswer::State { state: "none".into(), detail } } else { unavailable(detail) });
    };
    let mut args = Map::new();
    if request == ViewerRequest::Input {
        let Some(events) = viewer_events(body) else {
            return Ok(ViewerAnswer::Refused { status: 400, error: "Send `events`: 1 to 200 pointer, scroll, key or text events.".into() });
        };
        args.insert("events".into(), Value::Array(events));
    }
    let answer = hub
        .desktop_exec(DesktopRequest {
            runtime_id: &runtime_id,
            run_id: "",
            workstream_id,
            op: request.op(),
            kind: setting.kind.as_str(),
            image: &setting.image,
            args: Value::Object(args),
            timeout_ms: request.timeout_ms(),
        })
        .await;
    if !answer.ok {
        return Ok(unavailable(answer.detail));
    }
    match request {
        ViewerRequest::Frame => {
            let data = answer.screenshot.as_ref().map(|shot| js::to_string(shot.get("data")).unwrap_or_default());
            let Some(data) = data else { return Ok(ViewerAnswer::Refused { status: 502, error: "The computer sent no picture.".into() }) };
            Ok(ViewerAnswer::Frame(decode_base64(&data)))
        }
        ViewerRequest::Input => Ok(ViewerAnswer::State { state: "running".into(), detail: answer.detail }),
        _ => {
            let reported = serde_json::from_str::<Value>(answer.output.as_deref().unwrap_or("{}")).ok().and_then(|output| output.get("state").cloned());
            let state = reported
                .as_ref()
                .and_then(Value::as_str)
                .filter(|state| ["none", "suspended", "starting", "running"].contains(state))
                .unwrap_or("none");
            Ok(ViewerAnswer::State { state: state.into(), detail: answer.detail })
        }
    }
}

/// `Buffer.from(text, "base64")`: lenient, as Node is, about padding, whitespace and the URL-safe alphabet.
fn decode_base64(text: &str) -> Vec<u8> {
    let cleaned: String = text
        .chars()
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            other => other,
        })
        .take_while(|c| *c != '=')
        .filter(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '/')
        .collect();
    let usable = if cleaned.len() % 4 == 1 { &cleaned[..cleaned.len() - 1] } else { &cleaned[..] };
    let config = base64::engine::GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent);
    base64::engine::GeneralPurpose::new(&base64::alphabet::STANDARD, config).decode(usable).unwrap_or_default()
}

/// What each kind of desktop is, as the run brief names it: `(what, use, share, open, keys, limit)`.
fn kind_brief(kind: DesktopKind) -> (&'static str, &'static str, &'static str, &'static str, &'static str, String) {
    const LINUX_USE: &str = "Use it to launch, see and click through GUI apps (Linux builds, browsers, Electron or cross-platform apps)";
    match kind {
        DesktopKind::Container => (
            "a throwaway Linux desktop in a container on the run's computer",
            LINUX_USE,
            "/workspace",
            "an executable or script from this checkout",
            "ctrl+q|return|…",
            "Containers have no fixed limit; each takes up to 2 CPUs and 4 GB.".into(),
        ),
        DesktopKind::MicroVm => (
            "a throwaway Linux desktop in its own lightweight virtual machine on the run's computer",
            LINUX_USE,
            "/workspace",
            "an executable or script from this checkout",
            "ctrl+q|return|…",
            "Micro virtual machines have no fixed limit; each takes up to 2 CPUs and 4 GB.".into(),
        ),
        DesktopKind::MacOs => (
            "a throwaway macOS virtual machine on the run's computer",
            "Use it to launch, see and click through GUI and macOS apps (including Autopilot's own native app)",
            "/Volumes/My Shared Files/worktree",
            "an app, bundle or executable from this checkout",
            "cmd+q|return|…",
            format!("At most {MACOS_GUEST_LIMIT} macOS desktops run on one Mac at once; when the limit is reached `start` says so."),
        ),
    }
}

/// `desktopPrompt`: what an engineering run with the desktop tool is told.
pub fn desktop_prompt(kind: DesktopKind) -> String {
    let (what, use_it, share, open, keys, limit) = kind_brief(kind);
    let linux = kind.is_linux();
    format!(
        r#"

## Test in a virtual desktop

This project runs apps under test in a virtual desktop: {a0}. {a1} instead of the user's screen. Never open windows, move the pointer or type on the user's own desktop; if the desktop cannot start, say so and stop there rather than falling back to the user's computer.{a2}

    autopilot desktop start                    boot it (the first start prepares the image; status shows progress)
    autopilot desktop open <path> [-- args…]   open {a3} inside it
    autopilot desktop screenshot [--out f.png] capture its screen; publish it with autopilot image add
    autopilot desktop click <x> <y> [--right] [--double]   coordinates in the screenshot's pixels
    autopilot desktop type "<text>"   ·   autopilot desktop key <{a4}>
    autopilot desktop exec -- <command>        run a shell command inside it
    autopilot desktop status   ·   autopilot desktop stop

The checkout is shared into the desktop read-only at {a5}, and `open` copies what you name out of it. A server the app needs must listen on an address the desktop can reach (`status` names this computer's address as seen from inside); 127.0.0.1 inside the desktop is the desktop itself. {a6} {a7}"#,
        a0 = what,
        a1 = use_it,
        a2 = if linux { " It runs Linux: build the app for Linux (inside the desktop with `exec`, or in this checkout when it targets Linux) — a macOS-only app needs the project's desktop set to macOS." } else { "" },
        a3 = open,
        a4 = keys,
        a5 = share,
        a6 = limit,
        a7 = if linux {
            "When this run ends the desktop is suspended and kept for the user, who opens it from the workstream to try what you built: leave the finished app open in it (`autopilot desktop open`) and do not `stop` the desktop. A kept desktop is deleted when the workstream is merged, archived or discarded; take the screenshots you need before you finish."
        } else {
            "The desktop is deleted when this run ends, whatever happens, so take the screenshots you need before you finish."
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exec_waits_as_long_as_the_agent_asks_within_bounds() {
        let body = |value: Value| json!({ "timeoutSeconds": value }).as_object().unwrap().clone();
        assert_eq!(op_timeout("exec", &Map::new()), 120_000);
        assert_eq!(op_timeout("exec", &body(json!(5))), 5_000);
        assert_eq!(op_timeout("exec", &body(json!("0.2"))), 1_000);
        assert_eq!(op_timeout("exec", &body(json!(100_000))), 1_800_000);
        assert_eq!(op_timeout("exec", &body(json!("soon"))), 120_000);
        assert_eq!(op_timeout("exec", &body(Value::Null)), 120_000);
        assert_eq!(op_timeout("start", &Map::new()), 900_000);
        assert_eq!(op_timeout("click", &Map::new()), 120_000);
    }

    #[test]
    fn only_known_viewer_events_pass() {
        let body = |events: Value| json!({ "events": events }).as_object().unwrap().clone();
        assert!(viewer_events(&body(json!([{ "type": "pointer", "x": 1 }, { "type": "text", "text": "a" }]))).is_some());
        assert!(viewer_events(&body(json!([]))).is_none());
        assert!(viewer_events(&body(json!([{ "type": "drag" }]))).is_none());
        assert!(viewer_events(&body(json!([1]))).is_none());
        assert!(viewer_events(&body(json!("pointer"))).is_none());
    }

    #[test]
    fn a_frame_decodes_as_node_reads_base64() {
        assert_eq!(decode_base64("aGk="), b"hi");
        assert_eq!(decode_base64("aGk"), b"hi");
        assert_eq!(decode_base64("aG\nk="), b"hi");
    }
}
