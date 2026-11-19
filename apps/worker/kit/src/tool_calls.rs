//! How every harness reports tool calls.
//!
//! The rule is the same for all of them: `started` emits the call when the
//! stream announces it, `completed` emits its result under the same `callId`,
//! and the chat projection folds the pair into one entry. A harness that only
//! reports finished calls sends `completed` alone. Output is not cut here;
//! the event cap bounds it.

use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use autopilot_contracts::events::{LineRange, ToolEdit};
use regex::Regex;
use serde_json::{json, Map, Value};

use crate::context::AdapterContext;

/// A call as the stream names it.
#[derive(Debug, Clone, Default)]
pub struct ToolCallRef {
    /// The harness's own id for the call, when its stream has one.
    pub call_id: Option<String>,
    pub name: Option<String>,
    pub args: Option<Value>,
}

/// What a finished call returned.
#[derive(Debug, Clone, Default)]
pub struct ToolCallResult {
    /// `None` means it succeeded.
    pub ok: Option<bool>,
    pub output: Option<Value>,
    pub exit_code: Option<f64>,
    /// The harness's own measurement; without it the time between the two events is used.
    pub duration_ms: Option<f64>,
    pub range: Option<LineRange>,
    pub edit: Option<ToolEdit>,
}

struct Open {
    name: String,
    args: Map<String, Value>,
    at: f64,
}

/// Pairs a stream's tool calls with their results and emits them.
pub struct ToolCalls {
    /// Calls seen, counting a started and completed pair once.
    pub count: usize,
    open: HashMap<String, Open>,
    now: Box<dyn Fn() -> f64 + Send>,
}

impl Default for ToolCalls {
    fn default() -> Self {
        Self::new()
    }
}

static READ_TOOL: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^read(_?file)?$").unwrap());
static FAILED_STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^(error|failed)$").unwrap());
static TERMINAL_STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)^(error|failed|completed|complete|success|done)$").unwrap());

/// A JSON number as JavaScript writes it: whole numbers without a fraction.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn finite(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// Tool arguments must be an object: the event contract rejects scalars.
pub fn as_record(value: Option<&Value>) -> Map<String, Value> {
    value.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// A tool result as text: harnesses send a string, content blocks or a structured value.
pub fn result_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.as_str().map(str::to_owned).or_else(|| part.get("text").and_then(Value::as_str).map(str::to_owned)))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(_)) => value.map(Value::to_string).unwrap_or_default(),
        Some(other) => autopilot_contracts::js::to_string(Some(other)).unwrap_or_default(),
    }
}

impl ToolCalls {
    pub fn new() -> Self {
        Self::with_clock(Box::new(autopilot_contracts::js::now_ms))
    }

    /// A clock the caller controls (tests move it, so durations are exact).
    pub fn with_clock(now: Box<dyn Fn() -> f64 + Send>) -> Self {
        Self { count: 0, open: HashMap::new(), now }
    }

    /// The call a result belongs to, while it is still running.
    pub fn pending(&self, call_id: Option<&str>) -> Option<(&str, &Map<String, Value>)> {
        let open = self.open.get(call_id?)?;
        Some((open.name.as_str(), &open.args))
    }

    pub fn started(&mut self, ctx: &AdapterContext, call: ToolCallRef, at: Option<f64>) {
        self.count += 1;
        let name = call.name.unwrap_or_else(|| "tool".into());
        let args = as_record(call.args.as_ref());
        let mut payload = json!({ "name": name, "args": args, "ok": true, "output": "" });
        if let Some(id) = call.call_id {
            payload["callId"] = json!(id);
            payload["phase"] = json!("started");
            self.open.insert(id, Open { name, args, at: at.unwrap_or_else(|| (self.now)()) });
        }
        ctx.emit("tool.call", payload);
    }

    pub fn completed(&mut self, ctx: &AdapterContext, call: ToolCallRef, result: ToolCallResult, at: Option<f64>) {
        let open = call.call_id.as_deref().and_then(|id| self.open.remove(id));
        if open.is_none() {
            self.count += 1;
        }
        let name = open.as_ref().map(|o| o.name.clone()).or(call.name).unwrap_or_else(|| "tool".into());
        let args = open.as_ref().map(|o| o.args.clone()).unwrap_or_else(|| as_record(call.args.as_ref()));
        let output = result_text(result.output.as_ref());
        let ok = result.ok != Some(false);
        // The started event already carries the arguments.
        let mut payload = json!({ "name": name, "args": if open.is_some() { Map::new() } else { args.clone() }, "ok": ok, "output": output, "phase": "completed" });
        if let Some(id) = call.call_id.as_ref() {
            payload["callId"] = json!(id);
        }
        let duration = result.duration_ms.filter(|n| n.is_finite()).or_else(|| open.as_ref().map(|o| (at.unwrap_or_else(|| (self.now)()) - o.at).max(0.0)));
        if let Some(duration) = duration {
            payload["durationMs"] = json!(duration.round() as i64);
        }
        if let Some(code) = result.exit_code.filter(|n| n.is_finite()) {
            payload["exitCode"] = number(code);
        }
        let range = result.range.or_else(|| (ok && READ_TOOL.is_match(&name)).then(|| read_range(&args, &output)).flatten());
        if let Some(range) = range {
            payload["range"] = json!({ "start": number(range.start), "end": number(range.end) });
        }
        if let Some(edit) = result.edit {
            payload["edit"] = json!({ "path": edit.path, "additions": number(edit.additions), "deletions": number(edit.deletions), "diff": edit.diff });
        }
        ctx.emit("tool.call", payload);
    }

    /// Report a tool event by the aliases harness streams use. A result, or
    /// a terminal status, makes it a completed call; an id alone, a started one.
    pub fn observe(&mut self, ctx: &AdapterContext, event: &Value) {
        let field = |path: &str| event.pointer(path).filter(|v| !v.is_null());
        let call_id = ["/callId", "/call_id", "/tool_call_id", "/toolCallId", "/id"]
            .iter()
            .find_map(|path| field(path).and_then(Value::as_str).filter(|s| !s.is_empty()))
            .map(str::to_owned);
        let name = ["/tool/name", "/tool", "/name", "/call/tool", "/message/tool"]
            .iter()
            .find_map(|path| field(path).filter(|v| !v.is_object()))
            .map(|v| crate::json::str_of(Some(v)))
            .unwrap_or_else(|| "tool".into());
        let args = ["/arguments", "/input", "/tool/input", "/call/arguments"].iter().find_map(|path| field(path)).cloned();
        let call = ToolCallRef { call_id, name: Some(name), args };
        let output = field("/output").or(field("/result")).cloned();
        let status = crate::json::str_of(event.get("status"));
        if output.is_none() && !TERMINAL_STATUS.is_match(&status) {
            self.started(ctx, call, None);
            return;
        }
        let result = ToolCallResult {
            ok: Some(!FAILED_STATUS.is_match(&status)),
            output,
            exit_code: finite(field("/exitCode").or(field("/exit_code"))),
            duration_ms: finite(field("/durationMs").or(field("/duration_ms"))),
            ..Default::default()
        };
        self.completed(ctx, call, result, None);
    }
}

static NUMBERED_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(\d+)(?:→|\||:|\t)").unwrap());

/// The lines a file read returned: the first and last numbered lines when
/// the tool numbers its output, else the 1-based `offset` and `limit` asked for.
pub fn read_range(args: &Map<String, Value>, output: &str) -> Option<LineRange> {
    let lines: Vec<&str> = output.split('\n').collect();
    let numbered = lines.iter().find(|line| !line.trim().is_empty()).is_some_and(|line| NUMBERED_LINE.is_match(line));
    if numbered {
        let numbers: Vec<f64> = lines.iter().filter_map(|line| NUMBERED_LINE.captures(line)).filter_map(|caps| caps[1].parse().ok()).collect();
        if let (Some(start), Some(end)) = (numbers.first(), numbers.last()) {
            if end >= start {
                return Some(LineRange { start: *start, end: *end });
            }
        }
    }
    let offset = finite(args.get("offset"));
    let limit = finite(args.get("limit"));
    if offset.is_none() && limit.is_none() {
        return None;
    }
    let start = offset.unwrap_or(1.0).max(1.0);
    let returned = (!output.is_empty()).then_some(lines.len() as f64);
    let count = match (limit, returned) {
        (Some(limit), Some(returned)) => Some(limit.min(returned)),
        (Some(limit), None) => Some(limit),
        (None, returned) => returned,
    }?;
    Some(LineRange { start, end: start + count.max(1.0) - 1.0 })
}

fn count_changes(diff: &str) -> (f64, f64) {
    let (mut additions, mut deletions, mut in_hunk) = (0.0, 0.0, false);
    for line in diff.split('\n') {
        if line.starts_with("@@") {
            in_hunk = true;
        } else if !in_hunk {
            // File headers also start with + and -; only hunk lines are changes.
            continue;
        } else if line.starts_with('+') {
            additions += 1.0;
        } else if line.starts_with('-') {
            deletions += 1.0;
        }
    }
    (additions, deletions)
}

/// A file as `file.changed` names it: relative to the worktree when inside it.
pub fn worktree_path(worktree: &Path, file: &str) -> String {
    let path = Path::new(file);
    if worktree.as_os_str().is_empty() || !path.is_absolute() {
        return file.to_owned();
    }
    match path.strip_prefix(worktree) {
        Ok(relative) if !relative.as_os_str().is_empty() => relative.display().to_string(),
        _ => file.to_owned(),
    }
}

/// A file edit from the unified diff a harness reports for it.
pub fn edit_from_diff(file: &str, diff: &str) -> ToolEdit {
    let (additions, deletions) = count_changes(diff);
    ToolEdit { path: file.to_owned(), additions, deletions, diff: diff.to_owned() }
}

/// One hunk of a structured patch, each line prefixed with ` `, `+` or `-`.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PatchHunk {
    pub old_start: i64,
    pub old_lines: i64,
    pub new_start: i64,
    pub new_lines: i64,
    pub lines: Vec<String>,
}

/// A file edit from structured hunks.
pub fn edit_from_hunks(file: &str, hunks: &[PatchHunk]) -> ToolEdit {
    let mut body = vec![format!("--- a/{file}"), format!("+++ b/{file}")];
    for hunk in hunks {
        body.push(format!("@@ -{},{} +{},{} @@", hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines));
        body.extend(hunk.lines.iter().cloned());
    }
    edit_from_diff(file, &body.join("\n"))
}

/// A file edit from the text it replaced and the text it wrote, when the
/// harness reports no diff. Where in the file it sits is unknown, so the hunk
/// has no line numbers.
pub fn edit_from_strings(file: &str, before: &str, after: &str) -> ToolEdit {
    let removed: Vec<&str> = if before.is_empty() { Vec::new() } else { before.split('\n').collect() };
    let added: Vec<&str> = if after.is_empty() { Vec::new() } else { after.split('\n').collect() };
    let mut head = 0;
    while head < removed.len() && head < added.len() && removed[head] == added[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < removed.len() - head && tail < added.len() - head && removed[removed.len() - 1 - tail] == added[added.len() - 1 - tail] {
        tail += 1;
    }
    let mut body = vec![format!("--- a/{file}"), format!("+++ b/{file}"), "@@".to_owned()];
    body.extend(removed[..head].iter().map(|line| format!(" {line}")));
    body.extend(removed[head..removed.len() - tail].iter().map(|line| format!("-{line}")));
    body.extend(added[head..added.len() - tail].iter().map(|line| format!("+{line}")));
    body.extend(removed[removed.len() - tail..].iter().map(|line| format!(" {line}")));
    edit_from_diff(file, &body.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{context_with, Recorded};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn clock() -> (Arc<AtomicU64>, Box<dyn Fn() -> f64 + Send>) {
        let time = Arc::new(AtomicU64::new(0));
        let reader = time.clone();
        (time, Box::new(move || reader.load(Ordering::SeqCst) as f64))
    }

    #[test]
    fn a_started_and_completed_pair_folds_by_call_id() {
        let sink = Arc::new(Recorded::default());
        let ctx = context_with(Path::new("/repo"), sink.clone());
        let (time, now) = clock();
        let mut tools = ToolCalls::with_clock(now);
        tools.started(&ctx, ToolCallRef { call_id: Some("c1".into()), name: Some("Bash".into()), args: Some(json!({ "command": "ls" })) }, None);
        time.store(1500, Ordering::SeqCst);
        tools.completed(&ctx, ToolCallRef { call_id: Some("c1".into()), ..Default::default() }, ToolCallResult { output: Some(json!("a\nb")), exit_code: Some(0.0), ..Default::default() }, None);
        assert_eq!(tools.count, 1);
        let events = sink.events.lock().unwrap();
        assert_eq!(events[0].1["phase"], "started");
        assert_eq!(events[1].1["phase"], "completed");
        assert_eq!(events[1].1["name"], "Bash");
        assert_eq!(events[1].1["durationMs"], 1500);
        assert_eq!(events[1].1["exitCode"], 0);
        assert_eq!(events[1].1["args"], json!({}));
    }

    #[test]
    fn a_read_reports_its_line_range() {
        assert_eq!(read_range(&Map::new(), "    10→a\n    11→b\n"), Some(LineRange { start: 10.0, end: 11.0 }));
        let args = as_record(Some(&json!({ "offset": 5, "limit": 3 })));
        assert_eq!(read_range(&args, "a\nb"), Some(LineRange { start: 5.0, end: 6.0 }));
        assert_eq!(read_range(&Map::new(), "plain"), None);
    }

    #[test]
    fn edits_count_their_changes() {
        let edit = edit_from_strings("a.txt", "one\ntwo\nthree", "one\n2\nthree");
        assert_eq!((edit.additions, edit.deletions), (1.0, 1.0));
        assert!(edit.diff.contains("-two\n+2"));
        let hunks = vec![PatchHunk { old_start: 1, old_lines: 1, new_start: 1, new_lines: 2, lines: vec![" a".into(), "+b".into()] }];
        assert_eq!(edit_from_hunks("f", &hunks).additions, 1.0);
        assert_eq!(worktree_path(Path::new("/repo"), "/repo/src/a.rs"), "src/a.rs");
        assert_eq!(worktree_path(Path::new("/repo"), "/elsewhere/a.rs"), "/elsewhere/a.rs");
    }

    #[test]
    fn observe_reads_loose_tool_events() {
        let sink = Arc::new(Recorded::default());
        let ctx = context_with(Path::new("/repo"), sink.clone());
        let mut tools = ToolCalls::new();
        tools.observe(&ctx, &json!({ "type": "tool_call", "callId": "x", "tool": "bash", "input": { "command": "ls" } }));
        tools.observe(&ctx, &json!({ "type": "tool_result", "callId": "x", "status": "error", "result": "boom" }));
        let events = sink.events.lock().unwrap();
        assert_eq!(events[1].1["ok"], false);
        assert_eq!(events[1].1["output"], "boom");
        assert_eq!(tools.count, 1);
    }
}
