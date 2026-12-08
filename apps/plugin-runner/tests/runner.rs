//! The runner as the server starts it (the plugin channel on fd 3), with the
//! probe plugin (`tests/probe`, built by `scripts/wasm-plugins.mjs`) trying
//! each of the sandbox's walls.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

struct Runner {
    child: Child,
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next: u64,
    /// The plugin's storage, as the server would keep it.
    storage: HashMap<(String, String), Value>,
    logs: Vec<String>,
}

impl Runner {
    fn start() -> Runner {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let theirs: OwnedFd = theirs.into();
        let raw = theirs.as_raw_fd();
        let mut command = Command::new(env!("CARGO_BIN_EXE_autopilot-plugin-runner"));
        command.env_clear().env("NODE_CHANNEL_FD", "3").env("AUTOPILOT_PLUGIN_CALL_DEADLINE_MS", "1500").stdin(Stdio::null()).stdout(Stdio::null());
        // SAFETY: only dup2 between fork and exec.
        unsafe {
            command.pre_exec(move || if libc::dup2(raw, 3) < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) });
        }
        let child = command.spawn().unwrap();
        drop(theirs);
        Runner { child, reader: BufReader::new(ours.try_clone().unwrap()), writer: ours, next: 1, storage: HashMap::new(), logs: Vec::new() }
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.writer, "{message}").unwrap();
    }

    /// Ask the runner something, answering its storage requests meanwhile.
    fn ask(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({ "kind": "request", "id": id, "method": method, "params": params }));
        loop {
            let mut line = String::new();
            assert!(self.reader.read_line(&mut line).unwrap() > 0, "the runner closed the channel");
            let message: Value = serde_json::from_str(&line).unwrap();
            match message["kind"].as_str() {
                Some("response") if message["id"] == id => {
                    return match message.get("error") {
                        Some(error) => Err(error.as_str().unwrap().to_string()),
                        None => Ok(message["result"].clone()),
                    };
                }
                Some("request") => {
                    let answer = self.serve(message["method"].as_str().unwrap(), &message["params"]);
                    self.send(&json!({ "kind": "response", "id": message["id"], "result": answer }));
                }
                Some("log") => self.logs.push(message["message"].as_str().unwrap().to_string()),
                _ => {}
            }
        }
    }

    fn serve(&mut self, method: &str, params: &Value) -> Value {
        let key = (params["collection"].as_str().unwrap().to_string(), params["key"].as_str().unwrap_or_default().to_string());
        match method {
            "storage.get" => self.storage.get(&key).cloned().unwrap_or(Value::Null),
            "storage.put" => {
                self.storage.insert(key, params["value"].clone());
                Value::Null
            }
            "storage.list" => json!(self.storage.iter().filter(|((collection, _), _)| *collection == key.0).map(|((_, key), value)| json!({ "key": key, "value": value })).collect::<Vec<_>>()),
            other => panic!("the probe asked for {other}"),
        }
    }

    fn tool(&mut self, id: &str, input: Value) -> Result<Value, String> {
        self.ask("tool", json!({ "id": id, "input": input, "context": { "projectId": "p1", "role": "engineering", "workstreamId": null } }))
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The probe component, or `None` (and the test skips) when it has not been built here.
fn probe() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/probe/probe.wasm");
    if path.exists() {
        return Some(path);
    }
    assert!(std::env::var_os("AUTOPILOT_REQUIRE_WASM_PLUGINS").is_none(), "{} is missing: run node scripts/wasm-plugins.mjs", path.display());
    eprintln!("skipped: {} is not built (node scripts/wasm-plugins.mjs)", path.display());
    None
}

fn set_up(network: &[&str]) -> Option<Runner> {
    let entry = probe()?;
    let mut runner = Runner::start();
    let setup = runner.ask("setup", json!({ "entry": entry, "plugin": { "id": "test.probe", "version": "1.0.0" }, "network": network })).unwrap();
    let tools: Vec<&str> = setup["tools"].as_array().unwrap().iter().map(|tool| tool["id"].as_str().unwrap()).collect();
    assert_eq!(tools, ["count", "fetch", "environment", "spin", "hoard", "panic"]);
    Some(runner)
}

#[test]
fn storage_and_logs_go_through_the_server() {
    let Some(mut runner) = set_up(&[]) else { return };
    assert_eq!(runner.tool("count", json!({})).unwrap(), json!({ "count": 1, "listed": 1 }));
    assert_eq!(runner.tool("count", json!({})).unwrap(), json!({ "count": 2, "listed": 1 }));
    assert_eq!(runner.storage[&("counts".to_string(), "calls".to_string())], json!(2));
    assert_eq!(runner.logs, ["counted 1", "counted 2"]);
}

#[test]
fn the_plugin_sees_no_files_environment_or_arguments() {
    let Some(mut runner) = set_up(&[]) else { return };
    let seen = runner.tool("environment", json!({})).unwrap();
    assert_eq!((seen["env"].as_u64(), seen["args"].as_u64()), (Some(0), Some(0)));
    assert!(seen["files"].is_string(), "reading / failed: {seen}");
}

#[test]
fn http_reaches_only_the_hosts_the_manifest_lists() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0u8; 4096];
            let _ = std::io::Read::read(&mut stream, &mut request);
            let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        }
    });
    let Some(mut runner) = set_up(&["127.0.0.1"]) else { return };
    assert_eq!(runner.tool("fetch", json!({ "url": format!("http://127.0.0.1:{port}/ok") })).unwrap(), json!({ "status": 204 }));
    let refused = runner.tool("fetch", json!({ "url": format!("http://localhost:{port}/ok") })).unwrap_err();
    assert!(refused.to_lowercase().contains("denied"), "{refused}");
    let refused = runner.tool("fetch", json!({ "url": "https://example.com/" })).unwrap_err();
    assert!(refused.to_lowercase().contains("denied"), "{refused}");
}

#[test]
fn a_runaway_call_is_stopped_and_the_next_call_still_answers() {
    let Some(mut runner) = set_up(&[]) else { return };
    assert_eq!(runner.tool("spin", json!({})).unwrap_err(), "The plugin did not answer in time and was stopped");
    let hoarded = runner.tool("hoard", json!({})).unwrap_err();
    assert!(hoarded.starts_with("The plugin failed"), "{hoarded}");
    let panicked = runner.tool("panic", json!({})).unwrap_err();
    assert!(panicked.starts_with("The plugin failed"), "{panicked}");
    assert_eq!(runner.tool("count", json!({})).unwrap()["count"], 1, "a fresh instance per call");
    assert_eq!(runner.ask("nope", json!({})).unwrap_err(), "Unknown request: nope");
}

#[test]
fn a_module_that_is_not_a_component_is_refused_at_setup() {
    let Some(_) = probe() else { return };
    let mut runner = Runner::start();
    let not_wasm = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let refused = runner.ask("setup", json!({ "entry": not_wasm, "plugin": { "id": "x", "version": "1" } })).unwrap_err();
    assert!(refused.contains("is not a WebAssembly component"), "{refused}");
    assert_eq!(runner.tool("count", json!({})).unwrap_err(), "The plugin is not set up");
}
