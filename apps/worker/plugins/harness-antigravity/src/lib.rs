//! Antigravity on the worker (the Gemini CLI successor, binary `agy`).

use std::path::Path;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use autopilot_contracts::harness::{DetectedHarness, HarnessModel, HarnessModelCatalog};
use autopilot_worker_kit::binaries::harness_binary;
use autopilot_worker_kit::env::{merged, process_env};
use autopilot_worker_kit::git::finalize_run;
use autopilot_worker_kit::harness::{definitions_from_json, harness_config_env};
use autopilot_worker_kit::homes::session_home;
use autopilot_worker_kit::loose::{read_loose, Loose, LooseShape};
use autopilot_worker_kit::tool_calls::ToolCalls;
use autopilot_worker_kit::models::{
    clean_lines, cli_model_catalog, dedupe, default_model_line, from_id, is_bullet, is_list_heading, model_id_str, strip_bullet, ModelProbe,
};
use autopilot_worker_kit::run::{extra_args, fail_message, harness_model, run_harness, setting, HarnessRun};
use autopilot_worker_kit::tools::agent_tool_env;
use autopilot_worker_kit::{AdapterContext, AdapterResult, WorkerHarness, WorkerPlugin};
use regex::Regex;
use serde_json::{json, Value};

const DEFINITION: &str = include_str!("../../../../../plugins/harness-antigravity/definition.json");

pub struct Antigravity;

#[async_trait]
impl WorkerHarness for Antigravity {
    fn id(&self) -> &'static str {
        "antigravity"
    }

    async fn run(&self, ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
        run(ctx).await
    }

    async fn models(&self, harness: &DetectedHarness, config_path: Option<&Path>, probe: &dyn ModelProbe) -> Option<anyhow::Result<HarnessModelCatalog>> {
        let env = harness_config_env(self, config_path);
        Some(Ok(cli_model_catalog(harness, &["models".into()], parse_antigravity_models, &env, probe).await))
    }
}

/// The plugin `autopilot.harness-antigravity`.
pub fn plugin() -> WorkerPlugin {
    WorkerPlugin { id: "autopilot.harness-antigravity", definitions: definitions_from_json(DEFINITION), harnesses: vec![Arc::new(Antigravity)] }
}

/// `agy models` has evolved between releases: accept a bulleted list and the
/// bare-id form, refusing prose headings.
pub fn parse_antigravity_models(text: &str) -> Vec<HarnessModel> {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.:/@+-]*$").unwrap());
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z ]+:$").unwrap());
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\(default\)").unwrap());
    let mut models = Vec::new();
    for raw in clean_lines(text) {
        if is_list_heading(&raw) || default_model_line(&raw).is_some() {
            continue;
        }
        let line = if is_bullet(&raw) { strip_bullet(&raw) } else { raw.clone() };
        if line.is_empty() || line.contains("  ") || line.contains("\t\t") || LABEL.is_match(&line) {
            continue;
        }
        let first = line.split_whitespace().next().unwrap_or_default();
        let first = first.strip_suffix("(default)").or_else(|| first.strip_suffix("(DEFAULT)")).unwrap_or(first);
        let Some(id) = model_id_str(first).filter(|id| ID.is_match(id)) else { continue };
        let mut model = from_id(&id, Some(&id));
        if MARK.is_match(&line) {
            model.default = Some(true);
        }
        models.push(model);
    }
    dedupe(models)
}

/// Where Antigravity's JSON lines keep each piece.
const SHAPE: LooseShape = LooseShape {
    reasoning: &["/text", "/content", "/message/text"],
    text: &["/text", "/content", "/message/text"],
    tool_trigger: &["/tool"],
};

/// What the stream gathered for the run.
pub(crate) struct Stream {
    pub last_text: String,
    pub last_error: String,
    pub tools: ToolCalls,
}

impl Stream {
    pub(crate) fn new(tools: ToolCalls) -> Self {
        Self { last_text: String::new(), last_error: String::new(), tools }
    }
}

/// Print mode writes the answer as text rather than a JSON stream, so unknown
/// lines are assistant text and only JSON lines are interpreted.
/// `--dangerously-skip-permissions` is always passed: Autopilot's gate has
/// already decided, and an unattended run has nobody to answer a prompt.
async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let binary = harness_binary("antigravity", "agy");
    let mode = setting(ctx, "mode").unwrap_or_else(|| "accept-edits".into());
    let effort = setting(ctx, "effort").unwrap_or_else(|| "medium".into());
    let model = harness_model(ctx, "antigravity");
    // agy creates a log directory under the home on startup, which dies on a
    // read-only home; the run's state dir removes that failure mode.
    let home = session_home(ctx, "agy-home").await?;
    let mut args: Vec<String> = vec![
        "-p".into(),
        ctx.prompt.combined.clone(),
        "--mode".into(),
        mode.clone(),
        "--effort".into(),
        effort.clone(),
        "--log-file".into(),
        home.join("agy.log").display().to_string(),
    ];
    if let Some(model) = model {
        args.extend(["--model".into(), model]);
    }
    args.push("--dangerously-skip-permissions".into());
    args.extend(extra_args(ctx));
    let env = merged(merged(process_env(), agent_tool_env(ctx).await?), [("NO_COLOR", "1"), ("CI", "1")]);

    ctx.step(format!("Starting Antigravity ({mode}, effort {effort})"), 1, 3);
    let mut stream = Stream::new(ToolCalls::new());
    let mut on_line = |line: &str| handle_line(ctx, &mut stream, line);
    let result = run_harness(
        ctx,
        HarnessRun { binary, args, cwd: ctx.worktree.clone(), env, idle: None, max: None, on_line: &mut on_line, on_stderr: None },
    )
    .await?;
    if result.code != 0 {
        anyhow::bail!(fail_message(&result, "agy", &stream.last_error));
    }
    finalize_run(ctx, &stream.last_text, stream.tools.count, "Antigravity finished without file changes.").await
}

/// Maps one `agy -p` output line to events: plain text, or a JSON event.
pub(crate) fn handle_line(ctx: &AdapterContext, stream: &mut Stream, line: &str) {
    {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            let text = line.trim();
            if !text.is_empty() {
                stream.last_text = text.to_owned();
                ctx.emit("agent.message", json!({ "text": text }));
            }
            return;
        };
        match read_loose(&event, &SHAPE) {
            Loose::Error(message) => {
                stream.last_error = message;
                ctx.emit("agent.message", json!({ "text": format!("Error: {}", stream.last_error) }));
            }
            Loose::Thinking(text) => ctx.emit("agent.thinking", json!({ "text": text })),
            Loose::Text(text) => {
                stream.last_text = text.clone();
                ctx.emit("agent.message", json!({ "text": text }));
            }
            Loose::Tool => stream.tools.observe(ctx, &event),
            Loose::Other => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_lines_and_json_tool_lines_are_both_read() {
        use std::sync::Arc;
        let sink = Arc::new(autopilot_worker_kit::testing::Recorded::default());
        let ctx = autopilot_worker_kit::testing::context_with(std::path::Path::new("/repo"), sink.clone());
        let mut stream = Stream::new(ToolCalls::new());
        handle_line(&ctx, &mut stream, "Reading the repository.");
        handle_line(&ctx, &mut stream, &json!({ "type": "tool_call", "tool": "shell", "input": { "command": "ls" } }).to_string());
        handle_line(&ctx, &mut stream, &json!({ "type": "tool_result", "tool": "shell", "output": "a\n", "exitCode": 0, "durationMs": 30 }).to_string());
        assert_eq!(stream.last_text, "Reading the repository.");
        let calls: Vec<Value> = sink.events.lock().unwrap().iter().filter(|(k, _)| k == "tool.call").map(|(_, p)| Value::Object(p.clone())).collect();
        assert_eq!(
            calls,
            [
                json!({ "name": "shell", "args": { "command": "ls" }, "ok": true, "output": "" }),
                json!({ "name": "shell", "args": {}, "ok": true, "output": "a\n", "phase": "completed", "durationMs": 30, "exitCode": 0 }),
            ]
        );
    }

    #[test]
    fn a_bulleted_or_bare_list_is_accepted() {
        let models = parse_antigravity_models("Available models\n- gemini-3-pro\ngemini-3-flash\nSome prose:  here\n");
        assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gemini-3-pro", "gemini-3-flash"]);
    }
}
