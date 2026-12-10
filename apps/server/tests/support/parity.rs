#![allow(dead_code)]

use serde_json::{json, Value};

use super::Server;

pub fn is_generated(text: &str) -> bool {
    if text.starts_with("apmcp_") {
        return true;
    }
    let id = ["rpol_", "rnode_", "redge_", "toolv_", "toolg_", "mcp_", "mcpgrant_", "memshare_", "memver_", "audit_", "pnote_", "pntr_", "irl_", "prof_", "bracct_", "pmcp_", "cfg_", "pconv_", "int_", "ptask_", "dsel_", "dver_", "dgate_", "dreview_", "designrun_", "cred_", "pvf_", "init_", "item_", "ievt_", "pnt_", "apv_", "gnt_", "att_", "memcand_", "ws_", "task_", "run_", "repo_", "proj_"].iter().any(|prefix| {
        text.strip_prefix(prefix).is_some_and(|rest| rest.len() == 10 && rest.chars().all(|c| c.is_ascii_hexdigit()))
    });
    let timestamp = text.len() == 24 && text.ends_with('Z') && text.as_bytes()[10] == b'T';
    id || timestamp
}

/// Numbers compare by value, and with `mask` generated ids and timestamps compare as equal.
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
                        // Keep checking the date against the row; only its generated value varies.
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

/// `PARITY_RECORD=rust` rewrites the recordings; `PARITY_RECORD_GROUPS=a,b` limits that to those groups.
#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Verify,
    Record,
}

pub fn mode(group: &str) -> Mode {
    let only = std::env::var("PARITY_RECORD_GROUPS").unwrap_or_default();
    if !only.trim().is_empty() && !only.split(',').any(|name| name.trim() == group) {
        return Mode::Verify;
    }
    match std::env::var("PARITY_RECORD").as_deref() {
        Ok("rust") => Mode::Record,
        Ok(other) if !other.is_empty() => panic!("PARITY_RECORD is `rust`, not {other:?}: the TypeScript API is gone"),
        _ => Mode::Verify,
    }
}

pub fn fixture(group: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/parity/{group}.json"))
}

/// `os` and `arch` of `rt_local`, masked as `<host>` so a recording made on one machine holds on another.
pub fn is_host_platform(object: &serde_json::Map<String, Value>, key: &str) -> bool {
    (key == "os" || key == "arch") && object.get("id").and_then(Value::as_str) == Some("rt_local")
}

pub fn masked_path(path: &str) -> String {
    path.split('/').map(|segment| if is_generated(segment) { "<generated>" } else { segment }).collect::<Vec<_>>().join("/")
}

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
            Mode::Record => Vec::new(),
            Mode::Verify => {
                let path = fixture(group);
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|err| panic!("{}: {err}; record it with PARITY_RECORD=rust", path.display()));
                // Generated dates also appear inside memory citations.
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

    pub async fn same(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        self.call(method, path, body).await.1
    }

    pub async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call_with(method, path, body, &[]).await
    }

    pub async fn call_with(&mut self, method: &str, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (u16, Value) {
        let answer = self.server.call_with(method, path, body.as_ref(), headers).await;
        self.observe(&format!("{method} {}", masked_path(path)), body, answer.clone());
        answer
    }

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

    pub fn finish(self) -> Vec<String> {
        match self.mode {
            Mode::Record => {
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

pub async fn rows_json(db: &sqlx::PgPool, sql: &str) -> Value {
    let wrapped = format!("select coalesce(json_agg(r), '[]'::json) from ({sql}) r");
    sqlx::query_scalar::<_, Value>(&wrapped).fetch_one(db).await.unwrap_or_else(|err| panic!("{err}: {sql}"))
}


pub fn compare_transcript(name: &str, steps: &[Value]) {
    let group = format!("live/{name}");
    let path = fixture(&group);
    if mode(&group) == Mode::Record {
        write_recording(&path, steps);
        return;
    }
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}; record it with PARITY_RECORD=rust", path.display()));
    let recorded: Vec<Value> = serde_json::from_str(&text).unwrap();
    for (expected, actual) in recorded.iter().zip(steps) {
        assert_eq!(
            expected,
            actual,
            "step {} differs\n recorded: {}\n now: {}",
            expected["step"],
            serde_json::to_string_pretty(expected).unwrap(),
            serde_json::to_string_pretty(actual).unwrap()
        );
    }
    assert_eq!(recorded.len(), steps.len(), "the number of steps differs from the recording");
}

pub fn recorded_transcript(name: &str) -> Vec<Value> {
    let path = fixture(&format!("live/{name}"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}; record it with PARITY_RECORD=rust", path.display()));
    serde_json::from_str(&text).unwrap()
}

fn write_recording(path: &std::path::Path, steps: &[Value]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_string_pretty(steps).unwrap() + "\n").unwrap();
}
