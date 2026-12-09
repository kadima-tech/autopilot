//! `autopilot credential …`: a named credential from the project credential
//! store written into one file of the run's checkout, once the user approves
//! that one write.
//!
//! `write --name … --path …` asks (`<grant url>`), waits one slice for the
//! user's answer (`<grant url>/<id>/status`) and, once approved, has the
//! control plane write it (`<grant url>/<id>/write`). `wait <id>` keeps
//! waiting and writes; `write --approval <id>` writes an approved request.
//! Nothing printed here ever holds the value: the control plane never sends it.

use std::time::Duration;

use serde_json::{json, Map, Value};

use super::{await_decision, json_text as text, post, take_value, Auth, ToolConfig, ToolOutcome, Waited};

/// As `discovery wait`: shorter than any harness's shell-command limit, so
/// the command is never killed mid-wait.
const WAIT_SLICE: Duration = Duration::from_secs(100);

enum Credential {
    Request(Value),
    Wait(String),
    Write(String),
}

fn parse(args: &[String]) -> Result<Credential, ToolOutcome> {
    match args.first().map(String::as_str) {
        Some("wait") => match &args[1..] {
            [id] => Ok(Credential::Wait(id.clone())),
            _ => Err(ToolOutcome::usage("credential wait needs the request's id")),
        },
        Some("write") => {
            let mut body = Map::new();
            let mut approval = None;
            let mut i = 1;
            while i < args.len() {
                let flag = args[i].as_str();
                match flag {
                    "--name" | "--path" | "--reason" => {
                        body.insert(flag.trim_start_matches("--").to_owned(), json!(take_value(args, i, flag)?));
                    }
                    "--approval" => approval = Some(take_value(args, i, flag)?),
                    "--help" | "-h" => return Err(ToolOutcome::usage("")),
                    other => return Err(ToolOutcome::usage(&format!("credential write does not take {other}"))),
                }
                i += 2;
            }
            match approval {
                Some(id) if body.is_empty() => Ok(Credential::Write(id)),
                Some(_) => Err(ToolOutcome::usage("credential write takes --approval alone, or --name and --path")),
                None if body.contains_key("name") && body.contains_key("path") => Ok(Credential::Request(Value::Object(body))),
                None => Err(ToolOutcome::usage("credential write needs --name and --path")),
            }
        }
        _ => Err(ToolOutcome::usage("credential supports write and wait")),
    }
}

fn base(url: &str) -> &str {
    url.trim_end_matches('/')
}

async fn write(url: &str, id: &str, auth: &Auth) -> ToolOutcome {
    match post(&format!("{}/{id}/write", base(url)), auth, &json!({})).await {
        Ok(data) => ToolOutcome::print(vec![data.get("result").map(|result| text(result, "message")).unwrap_or_default()]),
        Err(message) => ToolOutcome::fail(message),
    }
}

/// Wait one slice for the answer, then write when it is approved.
async fn wait_and_write(url: &str, id: &str, auth: &Auth, config: &ToolConfig) -> ToolOutcome {
    let slice = config.approval_timeout_ms.filter(|ms| *ms > 0).map(Duration::from_millis).map_or(WAIT_SLICE, |ms| ms.min(WAIT_SLICE));
    eprintln!("autopilot: Waiting for the user to approve or decline this credential write in Autopilot…");
    let status_url = format!("{}/{id}/status", base(url));
    match await_decision(&status_url, id, auth, tokio::time::Instant::now() + slice).await {
        Waited::Failed(message) => ToolOutcome::fail(message),
        Waited::Pending(status) => ToolOutcome::print(vec![text(&status, "message")]),
        Waited::Decided(status) if text(&status, "decision") == "approved" => write(url, id, auth).await,
        Waited::Decided(status) => ToolOutcome { stdout: Vec::new(), stderr: vec![format!("autopilot: {}", text(&status, "message"))], code: 1 },
    }
}

pub(super) async fn run(args: &[String], url: &str, auth: &Auth, config: &ToolConfig) -> ToolOutcome {
    let command = match parse(args) {
        Ok(command) => command,
        Err(outcome) => return outcome,
    };
    match command {
        Credential::Write(id) => write(url, &id, auth).await,
        Credential::Wait(id) => wait_and_write(url, &id, auth, config).await,
        Credential::Request(body) => {
            let data = match post(base(url), auth, &body).await {
                Ok(data) => data,
                Err(message) => return ToolOutcome::fail(message),
            };
            let id = data.get("result").map(|result| text(result, "approvalId")).unwrap_or_default();
            if id.is_empty() {
                return ToolOutcome::fail("the control plane did not record the request".to_owned());
            }
            wait_and_write(url, &id, auth, config).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{run_tool_command, CONFIG_FILE};
    use super::*;

    /// A control plane that answers each request in turn; records each request line and body.
    fn answering(answers: Vec<Value>) -> (String, std::thread::JoinHandle<Vec<(String, String)>>) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/agent/tools/credential-file", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            answers
                .into_iter()
                .map(|answer| {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = Vec::new();
                    let mut buf = [0u8; 8192];
                    // Until the headers and the body they announce have arrived.
                    loop {
                        let read = stream.read(&mut buf).unwrap();
                        request.extend_from_slice(&buf[..read]);
                        let text = String::from_utf8_lossy(&request).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                            if body.len() >= length || read == 0 {
                                break;
                            }
                        }
                    }
                    let body = answer.to_string();
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
                    let text = String::from_utf8_lossy(&request).to_string();
                    let (head, sent) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
                    (head.lines().next().unwrap_or_default().to_owned(), sent.to_owned())
                })
                .collect()
        });
        (url, server)
    }

    fn configured(url: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CONFIG_FILE), json!({ "grants": { "credential.file": url }, "token": "t" }).to_string()).unwrap();
        dir
    }

    fn words(args: &[&str]) -> Vec<String> {
        args.iter().map(|word| (*word).to_owned()).collect()
    }

    #[tokio::test]
    async fn an_approved_request_is_written_once_and_prints_no_value() {
        let (url, server) = answering(vec![
            json!({ "ok": true, "result": { "approvalId": "apv_1", "decision": "pending" } }),
            json!({ "ok": true, "result": { "decision": "pending" } }),
            json!({ "ok": true, "result": { "decision": "approved" } }),
            json!({ "ok": true, "result": { "written": true, "message": "Wrote CM_TOKEN into secrets/token. The value is not shown to you." } }),
        ]);
        let dir = configured(&url);
        let args = words(&["credential", "write", "--name", "CM_TOKEN", "--path", "secrets/token", "--reason", "sops"]);
        let outcome = run_tool_command(args, Some(dir.path()), &mut std::io::empty()).await;
        let requests = server.join().unwrap();
        assert_eq!(outcome.code, 0, "{:?}", outcome.stderr);
        assert_eq!(outcome.stdout, vec!["Wrote CM_TOKEN into secrets/token. The value is not shown to you."]);
        let lines: Vec<&str> = requests.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(
            lines,
            [
                "POST /api/agent/tools/credential-file HTTP/1.1",
                "POST /api/agent/tools/credential-file/apv_1/status HTTP/1.1",
                "POST /api/agent/tools/credential-file/apv_1/status HTTP/1.1",
                "POST /api/agent/tools/credential-file/apv_1/write HTTP/1.1",
            ]
        );
        let asked: Value = serde_json::from_str(&requests[0].1).unwrap();
        assert_eq!(asked, json!({ "name": "CM_TOKEN", "path": "secrets/token", "reason": "sops" }));
    }

    #[tokio::test]
    async fn a_declined_request_writes_nothing_and_fails() {
        let (url, server) = answering(vec![
            json!({ "ok": true, "result": { "approvalId": "apv_2", "decision": "pending" } }),
            json!({ "ok": true, "result": { "decision": "declined", "message": "Declined: nothing was written." } }),
        ]);
        let dir = configured(&url);
        let outcome = run_tool_command(words(&["credential", "write", "--name", "K", "--path", "p"]), Some(dir.path()), &mut std::io::empty()).await;
        let requests = server.join().unwrap();
        assert_eq!(outcome.code, 1);
        assert_eq!(outcome.stderr, vec!["autopilot: Declined: nothing was written."]);
        assert_eq!(requests.len(), 2, "no write is asked for: {requests:?}");
    }

    #[test]
    fn a_request_needs_a_name_and_a_path_or_an_approval_alone() {
        assert!(matches!(parse(&words(&["write", "--name", "K", "--path", "p"])), Ok(Credential::Request(_))));
        assert!(matches!(parse(&words(&["write", "--approval", "apv_1"])), Ok(Credential::Write(id)) if id == "apv_1"));
        assert!(matches!(parse(&words(&["wait", "apv_1"])), Ok(Credential::Wait(id)) if id == "apv_1"));
        for bad in [&["write", "--name", "K"][..], &["write", "--approval", "a", "--name", "K"], &["write", "--value", "x"], &["read"], &["wait"]] {
            assert!(parse(&words(bad)).is_err(), "{bad:?}");
        }
    }
}
