//! The parity harness: one group's requests answered by one side, recorded
//! or compared with `tests/fixtures/parity/<group>.json`. Each area keeps its
//! groups in a test file of its own (`tests/parity_<area>.rs`).

#![allow(dead_code)]

use serde_json::{json, Value};

use super::{Server, Side};

/// Generated ids and timestamps differ between two writes by design.
pub fn is_generated(text: &str) -> bool {
    // An MCP token (and its display prefix) is random by design.
    if text.starts_with("apmcp_") {
        return true;
    }
    let id = ["rpol_", "rnode_", "redge_", "toolv_", "toolg_", "mcp_", "mcpgrant_", "memshare_", "memver_", "audit_", "pnote_", "pntr_", "irl_", "prof_", "bracct_", "pmcp_", "cfg_", "pconv_", "int_", "ptask_", "dsel_", "dver_", "dgate_", "dreview_", "designrun_", "cred_", "pvf_", "init_", "item_", "ievt_", "pnt_", "apv_", "gnt_", "att_", "memcand_", "ws_", "task_", "run_", "repo_", "proj_"].iter().any(|prefix| {
        text.strip_prefix(prefix).is_some_and(|rest| rest.len() == 10 && rest.chars().all(|c| c.is_ascii_hexdigit()))
    });
    let timestamp = text.len() == 24 && text.ends_with('Z') && text.as_bytes()[10] == b'T';
    id || timestamp
}

/// Numbers compare by value (JavaScript has one number type), and with
/// `mask` generated ids and timestamps compare as equal.
pub fn normalize(value: &Value, mask: bool) -> Value {
    match value {
        Value::Number(number) => json!(number.as_f64()),
        Value::String(text) if mask && is_generated(text) => json!("<generated>"),
        // A credential store key embeds its server's id (`mcp:pmcp_…:TOKEN`).
        Value::String(text) if mask && text.split(':').any(is_generated) => {
            json!(text.split(':').map(|part| if is_generated(part) { "<generated>" } else { part }).collect::<Vec<_>>().join(":"))
        }
        Value::Array(items) => Value::Array(items.iter().map(|item| normalize(item, mask)).collect()),
        Value::Object(map) => {
            let mut sorted: Vec<_> = map.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(b.0));
            Value::Object(sorted.into_iter().map(|(k, v)| {
                let normalized = if mask && k == "citation" {
                    v.as_str().and_then(|citation| {
                        let mut parts: Vec<_> = citation.split(" · ").collect();
                        let date = *parts.get(3)?;
                        chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()?;
                        // Keep checking the date's relationship to the row;
                        // only its generated value varies between runs.
                        if let Some(assessed) = map.get("assessedAt").and_then(Value::as_str).filter(|at| is_generated(at)) {
                            assert_eq!(date, &assessed[..10], "a memory citation must use its assessment date");
                        }
                        parts[3] = "<generated>";
                        Some(json!(parts.join(" · ")))
                    }).unwrap_or_else(|| normalize(v, mask))
                } else {
                    normalize(v, mask)
                };
                (k.clone(), normalized)
            }).collect())
        }
        other => other.clone(),
    }
}

/// Which side a run answers from, and whether it writes the recordings.
///
/// By default the Rust server answers and each answer must equal the
/// recording. `PARITY_RECORD=rust` writes the Rust answers as the new
/// recordings instead (after a deliberate change; review the fixture diff).
/// A group is first recorded from the TypeScript handler it replaces
/// (`PARITY_RECORD=typescript`), before that handler is deleted.
/// `PARITY_RECORD_GROUPS=notes,usage` records only those groups and
/// verifies the rest.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Verify,
    Record(Side),
}

pub fn mode(group: &str) -> Mode {
    let only = std::env::var("PARITY_RECORD_GROUPS").unwrap_or_default();
    if !only.trim().is_empty() && !only.split(',').any(|name| name.trim() == group) {
        return Mode::Verify;
    }
    match std::env::var("PARITY_RECORD").as_deref() {
        Ok("rust") => Mode::Record(Side::Rust),
        Ok("typescript") => Mode::Record(Side::TypeScript),
        Ok(other) if !other.is_empty() => panic!("PARITY_RECORD is `rust` or `typescript`, not {other:?}"),
        _ => Mode::Verify,
    }
}

/// For a group run once under each value of a switch (`AUTOPILOT_PLUGIN_HOST`):
/// whether the run under `value` writes the recording. A recording is made
/// from the side `PARITY_RECORD` names, by the one run of that value.
pub fn records_here(group: &str, value: &str) -> bool {
    match mode(group) {
        Mode::Verify => true,
        Mode::Record(Side::TypeScript) => value == "typescript",
        Mode::Record(Side::Rust) => value == "rust",
    }
}

pub fn fixture(group: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/parity/{group}.json"))
}

/// Whether `key` of this object is the platform of the machine the server
/// runs on (`os` or `arch` of its own runtime, `rt_local`), masked as
/// `<host>` so a recording made on one machine holds on another.
pub fn is_host_platform(object: &serde_json::Map<String, Value>, key: &str) -> bool {
    (key == "os" || key == "arch") && object.get("id").and_then(Value::as_str) == Some("rt_local")
}

/// A path with its generated ids masked, so it names the same step in every run.
pub fn masked_path(path: &str) -> String {
    path.split('/').map(|segment| if is_generated(segment) { "<generated>" } else { segment }).collect::<Vec<_>>().join("/")
}

/// One group's requests, in order: answered by one side and either recorded
/// or compared with the recording, step by step.
pub struct Check<'a> {
    pub server: &'a Server,
    pub group: &'static str,
    pub mode: Mode,
    pub steps: Vec<Value>,
    pub recorded: Vec<Value>,
    pub failures: Vec<String>,
}

impl<'a> Check<'a> {
    pub fn new(server: &'a Server, group: &'static str) -> Check<'a> {
        let mode = mode(group);
        let recorded = match mode {
            Mode::Record(_) => Vec::new(),
            Mode::Verify => {
                let path = fixture(group);
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|err| panic!("{}: {err}; record it with PARITY_RECORD=rust", path.display()));
                // Generated dates also appear inside memory citations. Apply
                // the same masking to old recordings and today's answers.
                let mut entries: Vec<Value> = serde_json::from_str(&text).unwrap();
                for entry in &mut entries {
                    entry["request"] = normalize(&entry["request"], true);
                    entry["response"] = normalize(&entry["response"], true);
                }
                entries
            }
        };
        Check { server, group, mode, steps: Vec::new(), recorded, failures: Vec::new() }
    }

    pub fn side(&self) -> Side {
        match self.mode {
            Mode::Record(side) => side,
            Mode::Verify => Side::Rust,
        }
    }

    /// A request to the side under test; its answer is recorded or checked.
    pub async fn same(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        self.call(method, path, body).await.1
    }

    pub async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call_with(method, path, body, &[]).await
    }

    pub async fn call_with(&mut self, method: &str, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (u16, Value) {
        let answer = self.server.call_with(self.side(), method, path, body.as_ref(), headers).await;
        self.observe(&format!("{method} {}", masked_path(path)), body, answer.clone());
        answer
    }

    /// Something other than an HTTP answer that must stay the same, such as
    /// the chat events a write stored.
    pub fn observe(&mut self, step: &str, request: Option<Value>, (status, body): (u16, Value)) {
        let entry = json!({
            "step": step,
            "request": request.map(|body| normalize(&body, true)),
            "status": status,
            "response": normalize(&body, true),
        });
        let index = self.steps.len();
        if self.mode == Mode::Verify {
            match self.recorded.get(index) {
                Some(expected) if expected == &entry => {}
                Some(expected) => self.failures.push(format!(
                    "{} step {index}: {step}\n  recorded {}\n  rust     {}",
                    self.group,
                    serde_json::to_string(expected).unwrap(),
                    serde_json::to_string(&entry).unwrap()
                )),
                None => self.failures.push(format!("{} step {index}: {step} is not recorded", self.group)),
            }
        }
        self.steps.push(entry);
    }

    /// Writes the recording, or reports the differences.
    pub fn finish(self) -> Vec<String> {
        match self.mode {
            Mode::Record(_) => {
                write_recording(&fixture(self.group), &self.steps);
                Vec::new()
            }
            Mode::Verify => {
                let mut failures = self.failures;
                if self.steps.len() < self.recorded.len() {
                    failures.push(format!("{}: {} recorded step(s) were never made", self.group, self.recorded.len() - self.steps.len()));
                }
                failures
            }
        }
    }
}

pub fn id_of(answer: &Value, pointer: &str) -> String {
    answer.pointer(pointer).and_then(Value::as_str).unwrap_or_else(|| panic!("no {pointer} in {answer}")).to_string()
}

pub fn command(kind: &str, payload: Value) -> Value {
    json!({ "type": kind, "payload": payload })
}

/// Rows a step left behind, as JSON, for `observe`.
pub async fn rows_json(db: &sqlx::PgPool, sql: &str) -> Value {
    let wrapped = format!("select coalesce(json_agg(r), '[]'::json) from ({sql}) r");
    sqlx::query_scalar::<_, Value>(&wrapped).fetch_one(db).await.unwrap_or_else(|err| panic!("{err}: {sql}"))
}


/// The TypeScript side of a live comparison: what `run` produced with the
/// TypeScript side holding the scenario, kept in
/// `tests/fixtures/parity/live/<name>.json`. `PARITY_RECORD=typescript` runs
/// it and writes the recording; otherwise the recording is read, so the
/// comparison holds without a TypeScript API.
pub async fn typescript_transcript<F: std::future::Future<Output = Vec<Value>>>(name: &str, run: impl FnOnce() -> F) -> Vec<Value> {
    let group = format!("live/{name}");
    let path = fixture(&group);
    if mode(&group) == Mode::Record(Side::TypeScript) {
        let steps = run().await;
        write_recording(&path, &steps);
        return steps;
    }
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}; record it with PARITY_RECORD=typescript", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// Each side's transcript, step by step, against the TypeScript one.
/// `PARITY_RECORD=rust` writes the first side as the new recording instead
/// (after a deliberate change; review the fixture diff).
pub fn compare_transcripts(name: &str, typescript: &[Value], sides: &[(&str, Vec<Value>)]) {
    let group = format!("live/{name}");
    if mode(&group) == Mode::Record(Side::Rust) {
        if let Some((_, steps)) = sides.first() {
            write_recording(&fixture(&group), steps);
        }
        return;
    }
    for (side, steps) in sides {
        for (expected, actual) in typescript.iter().zip(steps) {
            assert_eq!(
                expected,
                actual,
                "{side}: step {} differs\n typescript: {}\n {side}: {}",
                expected["step"],
                serde_json::to_string_pretty(expected).unwrap(),
                serde_json::to_string_pretty(actual).unwrap()
            );
        }
        assert_eq!(typescript.len(), steps.len(), "{side}: the number of steps differs");
    }
}

fn write_recording(path: &std::path::Path, steps: &[Value]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_string_pretty(steps).unwrap() + "\n").unwrap();
}
