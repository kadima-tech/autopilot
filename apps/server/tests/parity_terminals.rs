//! Terminals answer as recorded (`terminals`): the listings, refusals and
//! shapes, and what a real shell in a real checkout does when it is typed
//! into, resized, streamed, exited, closed and left open at shutdown. The
//! shell's output is reduced to what it says, so the recording holds no
//! machine's paths, prompts or process ids.

mod support;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use regex::Regex;
use serde_json::{json, Value};

use support::parity::{Check, Mode};
use support::{start_with, Database, Server, Side, TOKEN};

fn git(cwd: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Parity")
        .env("GIT_AUTHOR_EMAIL", "parity@example.com")
        .env("GIT_COMMITTER_NAME", "Parity")
        .env("GIT_COMMITTER_EMAIL", "parity@example.com")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A mirror with one commit on `main`, as a project's repository has.
fn build_mirror(root: &Path, data_dir: &Path) {
    let source = root.join("source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    std::fs::write(source.join("README.md"), "terminals\n").unwrap();
    git(&source, &["add", "README.md"]);
    git(&source, &["commit", "-q", "-m", "first"]);
    let repos = data_dir.join("repos");
    std::fs::create_dir_all(&repos).unwrap();
    git(&repos, &["clone", "-q", "--bare", source.to_str().unwrap(), "repo_term.git"]);
}

async fn seed(db: &sqlx::PgPool, data_dir: &Path) {
    let mirror = data_dir.join("repos/repo_term.git").to_string_lossy().into_owned();
    let absent = data_dir.join("repos/repo_absent.git").to_string_lossy().into_owned();
    for (id, mirror_path) in [("repo_term", mirror), ("repo_absent", absent)] {
        sqlx::query("insert into repos (id, project_id, name, mirror_path, default_branch) values ($1, 'proj_notes', $1, $2, 'main')")
            .bind(id)
            .bind(mirror_path)
            .execute(db)
            .await
            .unwrap();
    }
    for (id, repo) in [("ws_term", Some("repo_term")), ("ws_norepo", None)] {
        sqlx::query("insert into workstreams (id, project_id, title, repo_id, branch, base_branch) values ($1, 'proj_notes', $1, $2, 'ws/term', 'main')")
            .bind(id)
            .bind(repo)
            .execute(db)
            .await
            .unwrap();
    }
}

fn mask(value: Value, replacements: &[(String, String)]) -> Value {
    match value {
        Value::String(mut text) => {
            for (from, to) in replacements {
                text = text.replace(from.as_str(), to);
            }
            Value::String(text)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(|item| mask(item, replacements)).collect()),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, value)| match key.as_str() {
                    "shell" => (key, json!("<shell>")),
                    _ => (key, mask(value, replacements)),
                })
                .collect(),
        ),
        other => other,
    }
}

/// One server-sent events response, read a frame at a time.
struct Events {
    response: reqwest::Response,
    buffer: Vec<u8>,
}

impl Events {
    async fn next(&mut self) -> Option<Value> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(end) = self.buffer.windows(2).position(|pair| pair == b"\n\n") {
                let frame: Vec<u8> = self.buffer.drain(..end + 2).collect();
                let text = String::from_utf8_lossy(&frame);
                if let Some(data) = text.lines().find_map(|line| line.strip_prefix("data: ")) {
                    return Some(serde_json::from_str(data).unwrap());
                }
                continue;
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            match tokio::time::timeout(left, self.response.chunk()).await {
                Ok(Ok(Some(bytes))) => self.buffer.extend_from_slice(&bytes),
                _ => return None,
            }
        }
    }
}

struct Terminals<'a> {
    check: Check<'a>,
    masks: Vec<(String, String)>,
    ids: Vec<String>,
    served: Vec<String>,
}

impl<'a> Terminals<'a> {
    fn request(&self, method: &str, path: &str) -> reqwest::RequestBuilder {
        let server: &Server = self.check.server;
        let mut request = server.http.request(method.parse().unwrap(), format!("{}{path}", server.base)).bearer_auth(TOKEN);
        if self.check.side() == Side::TypeScript {
            request = request.header("x-autopilot-legacy", "1");
        }
        request
    }

    /// Each terminal id as `<term-N>`, numbered in the order the ids appear.
    fn learn_ids(&mut self, value: &Value) {
        match value {
            Value::String(text) if text.starts_with("term_") && text.len() == 21 => {
                if !self.ids.contains(text) {
                    self.ids.push(text.clone());
                    let label = format!("<term-{}>", self.ids.len());
                    self.masks.insert(0, (text.clone(), label));
                }
            }
            Value::Array(items) => items.iter().for_each(|item| self.learn_ids(item)),
            Value::Object(map) => map.values().for_each(|item| self.learn_ids(item)),
            _ => {}
        }
    }

    fn masked(&self, value: Value) -> Value {
        mask(value, &self.masks)
    }

    fn observe(&mut self, step: &str, request: Option<Value>, answer: (u16, Value)) {
        let step = self.masked(json!(step)).as_str().unwrap().to_string();
        let answer = (answer.0, self.masked(answer.1));
        self.check.observe(&step, request, answer);
    }

    async fn call(&mut self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call_described(method, path, body.clone(), body).await
    }

    /// As [`Terminals::call`], recording `described` in place of a body too large to keep.
    async fn call_described(&mut self, method: &str, path: &str, body: Option<Value>, described: Option<Value>) -> (u16, Value) {
        let mut request = self.request(method, path);
        if let Some(body) = &body {
            request = request.json(body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let served = response.headers().get("x-autopilot-served-by").and_then(|value| value.to_str().ok()).unwrap_or_default().to_string();
        let text = response.text().await.unwrap();
        let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        self.learn_ids(&value);
        if self.check.mode == Mode::Verify && served != "rust" {
            self.served.push(format!("{method} {path}: answered by {served:?}"));
        }
        self.observe(&format!("{method} {path}"), described, (status, value.clone()));
        (status, value)
    }

    async fn events(&self, id: &str) -> (u16, Option<String>, Events) {
        let response = self.request("GET", &format!("/api/terminals/{id}/output")).send().await.unwrap();
        let status = response.status().as_u16();
        let content_type = response.headers().get("content-type").and_then(|value| value.to_str().ok()).map(str::to_string);
        (status, content_type, Events { response, buffer: Vec::new() })
    }

    /// The replayed output, read again until `pattern` matches it; its first capture group.
    async fn wait_for(&self, id: &str, pattern: &str) -> String {
        let pattern = Regex::new(pattern).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (_, _, mut events) = self.events(id).await;
            let data = events.next().await.and_then(|frame| frame["data"].as_str().map(str::to_string)).unwrap_or_default();
            if let Some(found) = pattern.captures(&data) {
                return found.get(1).map_or_else(|| found[0].to_string(), |group| group.as_str().to_string());
            }
            assert!(Instant::now() < deadline, "never saw {pattern} in {data:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn type_line(&mut self, id: &str, line: &str) {
        let response = self.request("POST", &format!("/api/terminals/{id}/input")).json(&json!({ "data": format!("{line}\n") })).send().await.unwrap();
        assert_eq!(response.status().as_u16(), 200, "typing into {id}");
    }

    /// Run `command` in the shell and record what it printed after `label:`.
    async fn ask(&mut self, id: &str, label: &str, command: &str) {
        self.type_line(id, &format!("printf '{label}:%s:end\\n' \"{command}\"")).await;
        let said = self.wait_for(id, &format!("{label}:([^%\r\n]*):end\r?\n")).await;
        let said = self.masked(json!(said));
        self.check.observe(&format!("shell {label}"), Some(json!(command)), (200, said));
    }

    async fn list(&self, scope: &str) -> Vec<Value> {
        let response = self.request("GET", scope).send().await.unwrap();
        response.json::<Value>().await.unwrap()["terminals"].as_array().cloned().unwrap_or_default()
    }

    async fn wait_exited(&self, scope: &str, id: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.list(scope).await.iter().any(|terminal| terminal["id"] == id && terminal["status"] == "exited") {
            assert!(Instant::now() < deadline, "{id} never exited");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Frames until the stream ends, each masked; `output` frames are counted, not kept.
    async fn drain(&self, events: &mut Events) -> Value {
        let mut frames = Vec::new();
        while let Some(frame) = events.next().await {
            match frame["type"].as_str() {
                Some("output") => frames.push(json!({ "type": "output" })),
                Some("snapshot") => frames.push(json!({ "type": "snapshot", "terminal": self.masked(frame["terminal"].clone()) })),
                _ => frames.push(frame),
            }
        }
        frames.dedup();
        json!(frames)
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn wait_gone(pid: i32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    true
}

#[tokio::test(flavor = "multi_thread")]
async fn terminals_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let root = tempfile::tempdir().unwrap();
    build_mirror(root.path(), &data_dir);
    // A known shell and a terminal type the shell must be given in its place.
    let server = start_with(&data_dir, &database.url, &[("SHELL", "/bin/sh"), ("TERM", "dumb")]).await;
    let db = database.pool().await;
    seed(&db, &data_dir).await;

    let mut masks = Vec::new();
    for path in [data_dir.canonicalize().unwrap(), data_dir.clone()] {
        masks.push((path.to_string_lossy().into_owned(), "<data>".to_string()));
    }
    let mut t = Terminals { check: Check::new(&server, "terminals"), masks, ids: Vec::new(), served: Vec::new() };
    let ws = "/api/workstreams/ws_term/terminals";

    // Unknown scopes, and scopes with nowhere to open.
    t.call("GET", "/api/workstreams/ws_none/terminals", None).await;
    t.call("POST", "/api/workstreams/ws_none/terminals", Some(json!({}))).await;
    t.call("GET", "/api/repositories/repo_none/terminals", None).await;
    t.call("POST", "/api/repositories/repo_none/terminals", Some(json!({}))).await;
    t.call("POST", "/api/workstreams/ws_norepo/terminals", Some(json!({}))).await;
    t.call("POST", "/api/repositories/repo_absent/terminals", Some(json!({}))).await;

    // Opening prepares the checkout; sizes are truncated and clamped, names trimmed and cut.
    t.call("GET", ws, None).await;
    let (_, opened) = t.call("POST", ws, Some(json!({ "cols": 90.7, "rows": 20 }))).await;
    let first = opened["terminal"]["id"].as_str().unwrap().to_string();
    let (_, opened) = t.call("POST", ws, Some(json!({ "name": "  Build  ", "cols": 5, "rows": 1000 }))).await;
    let second = opened["terminal"]["id"].as_str().unwrap().to_string();
    let (_, opened) = t.call("POST", ws, Some(json!({ "name": "n".repeat(100), "cols": "wide" }))).await;
    let third = opened["terminal"]["id"].as_str().unwrap().to_string();
    t.call("GET", ws, None).await;

    // A login shell on a pty, in the checkout, with the terminal's environment.
    t.ask(&first, "ready", "$((6*7))").await;
    t.ask(&first, "size", "$(stty size)").await;
    t.ask(&first, "cwd", "$(pwd -P)").await;
    t.ask(&first, "env", "$TERM,$COLORTERM,$COLUMNS,$LINES").await;
    t.ask(&first, "tty", "$([ -t 0 ] && echo yes || echo no)").await;
    t.ask(&first, "unicode", "$(printf '\\303\\251\\360\\237\\230\\200')").await;

    // Resizing reaches the shell; values are read as JavaScript's Number reads them.
    let resize = format!("/api/terminals/{first}/resize");
    t.call("POST", &resize, Some(json!({ "cols": "120", "rows": 33.9 }))).await;
    t.ask(&first, "resized", "$(stty size)").await;
    t.call("POST", &resize, Some(json!({ "cols": null }))).await;
    t.ask(&first, "narrowed", "$(stty size)").await;
    t.call("POST", &resize, Some(json!([]))).await;
    t.call("POST", "/api/terminals/term_nope/resize", Some(json!({ "cols": 80, "rows": 24 }))).await;

    // Input refusals.
    let input = format!("/api/terminals/{first}/input");
    t.call("POST", &input, Some(json!({}))).await;
    t.call("POST", &input, Some(json!({ "data": "" }))).await;
    t.call("POST", &input, Some(json!({ "data": 5 }))).await;
    t.call_described("POST", &input, Some(json!({ "data": "x".repeat(64_001) })), Some(json!({ "data": "<64001 characters>" }))).await;
    t.call("POST", "/api/terminals/term_nope/input", Some(json!({ "data": "ls\n" }))).await;

    // The output stream: a snapshot with the recent output, then live output.
    let (status, content_type, mut events) = t.events(&first).await;
    let snapshot = events.next().await.unwrap();
    let replayed = snapshot["data"].as_str().unwrap_or_default().contains("ready:42:end");
    let shape = json!({ "type": snapshot["type"], "terminal": t.masked(snapshot["terminal"].clone()), "replayed": replayed, "contentType": content_type });
    t.check.observe("GET /api/terminals/<first>/output", None, (status, shape));
    t.type_line(&first, "printf 'live:%s\\n' streamed").await;
    let mut live = false;
    while let Some(frame) = events.next().await {
        if frame["type"] == "output" && frame["data"].as_str().unwrap_or_default().contains("live:streamed") {
            live = true;
            break;
        }
    }
    t.check.observe("live output", None, (200, json!(live)));
    let (status, _, missing) = t.events("term_nope").await;
    let body = missing.response.text().await.ok();
    t.check.observe("GET /api/terminals/term_nope/output", None, (status, json!(body.map(|text| serde_json::from_str::<Value>(&text).unwrap()))));

    // The replay keeps the last 200,000 characters.
    t.type_line(&second, "head -c 250000 /dev/zero | tr '\\000' a; printf 'cap:%s:end\\n' done").await;
    t.wait_for(&second, "cap:done:end").await;
    let (_, _, mut capped) = t.events(&second).await;
    let units = capped.next().await.unwrap()["data"].as_str().unwrap().encode_utf16().count();
    t.check.observe("replay length", None, (200, json!(units)));

    // A shell that exits: its status, a stream opened afterwards, and what it still accepts.
    t.type_line(&third, "exit 3").await;
    t.wait_exited(ws, &third).await;
    t.call("GET", ws, None).await;
    let (status, _, mut events) = t.events(&third).await;
    let frames = t.drain(&mut events).await;
    t.check.observe("GET /api/terminals/<third>/output after exit", None, (status, frames));
    t.call("POST", &format!("/api/terminals/{third}/input"), Some(json!({ "data": "ls\n" }))).await;
    t.call("POST", &format!("/api/terminals/{third}/resize"), Some(json!({ "cols": 80, "rows": 24 }))).await;
    t.call("DELETE", &format!("/api/terminals/{third}"), None).await;
    t.call("DELETE", &format!("/api/terminals/{third}"), None).await;

    // Closing ends the shell and every stream following it.
    t.type_line(&first, "printf 'pid:%s:end\\n' $$").await;
    let pid: i32 = t.wait_for(&first, r"pid:(\d+):end").await.parse().unwrap();
    let (_, _, mut events) = t.events(&first).await;
    events.next().await.unwrap();
    t.call("DELETE", &format!("/api/terminals/{first}"), Some(json!({}))).await;
    let mut ended = Vec::new();
    while let Some(frame) = events.next().await {
        if frame["type"] != "output" {
            ended.push(frame);
        }
    }
    t.check.observe("stream after close", None, (200, json!(ended)));
    t.check.observe("shell after close", None, (200, json!({ "gone": wait_gone(pid).await })));
    t.call("DELETE", &format!("/api/terminals/{first}"), None).await;
    t.call("POST", &input, Some(json!({ "data": "ls\n" }))).await;

    // A new terminal takes the first free number among the ones left.
    t.call("POST", ws, Some(json!({}))).await;
    t.call("GET", ws, None).await;

    // The planning view's shells work in the repository's main-branch checkout.
    let repo = "/api/repositories/repo_term/terminals";
    t.call("GET", repo, None).await;
    let (_, opened) = t.call("POST", repo, Some(json!({ "name": "Main", "cols": 80, "rows": 24 }))).await;
    let main = opened["terminal"]["id"].as_str().unwrap().to_string();
    t.ask(&main, "maincwd", "$(pwd -P)").await;
    t.ask(&main, "head", "$(git rev-parse --abbrev-ref HEAD)").await;
    t.call("GET", repo, None).await;
    t.call("GET", ws, None).await;

    // Shells still open when the server stops are ended with it.
    t.type_line(&main, "printf 'pid:%s:end\\n' $$").await;
    let pid: i32 = t.wait_for(&main, r"pid:(\d+):end").await.parse().unwrap();
    // SAFETY: plain signal delivery to the server this test started.
    unsafe { libc::kill(server.pid() as i32, libc::SIGTERM) };
    t.check.observe("shell after shutdown", None, (200, json!({ "gone": wait_gone(pid).await })));

    let mut failures = t.check.finish();
    failures.extend(t.served);
    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
