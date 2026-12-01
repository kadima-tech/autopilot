//! `autopilot investigate …`: look where the user's problem happens.
//!
//! Each operation posts to `<grant url>/<op>`. The control plane decides it
//! by the user's permission rules; when it needs the user's decision the
//! command waits for it (polling `status`) and, once approved, posts the same
//! operation again with the approval, which is good for that one call.

use std::time::Duration;

use autopilot_contracts::investigate::control_plane_read_subjects;
use serde_json::{json, Map, Value};

use super::{await_decision, json_text as text, post, Auth, ToolConfig, ToolOutcome, Waited};
use crate::process::APPROVAL_WAIT_MS;

const OPS: &[&str] = &["targets", "request", "propose", "status", "read", "run", "watch", "output", "stop", "note"];

/// How `propose` sets the identity up, as the control plane names it.
const SETUP_MODES: &[&str] = &["manual", "pull_request", "both"];

/// The operation and its body, from the words after `investigate`.
pub(super) fn parse(args: &[String]) -> Result<(String, Value), String> {
    let Some(op) = args.first().filter(|op| OPS.contains(&op.as_str())) else {
        return Err("investigate supports targets, request, propose, read, run, watch, output, stop and note".into());
    };
    let mut body = Map::new();
    let mut logs: Vec<Value> = Vec::new();
    let mut evidence: Vec<Value> = Vec::new();
    let mut steps: Vec<Value> = Vec::new();
    let mut positional: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            let command = args[i + 1..].join(" ");
            if command.trim().is_empty() {
                return Err("give the command after --".into());
            }
            body.insert("command".into(), json!(command));
            break;
        }
        let key = match arg {
            "--target" | "-t" | "--name" => "target",
            "--computer" | "-c" => "computer",
            "--scope" => "scope",
            "--kind" => "kind",
            "--log" => "log",
            "--data-dir" => "dataDir",
            "--process" => "process",
            "--port" => "port",
            "--cwd" => "cwd",
            "--lines" | "-n" => "lines",
            "--label" => "label",
            "--for" => "seconds",
            "--since" => "since",
            "--approval" => "approvalId",
            "--why" => "why",
            "--evidence" => "evidence",
            "--missing-access" => "missingAccess",
            "--grant" => "grant",
            "--env" => "envVar",
            "--login" => "login",
            "--environment" => "environment",
            "--identity" => "identity",
            "--setup" => "setupMode",
            "--step" => "step",
            "--found" => "discovery",
            other if other.starts_with("--") => return Err(format!("unknown option {other}")),
            other => {
                positional.push(other.to_owned());
                i += 1;
                continue;
            }
        };
        let Some(value) = args.get(i + 1).filter(|value| !value.starts_with("--")) else {
            return Err(format!("{arg} needs a value"));
        };
        match key {
            "log" => logs.push(json!(value)),
            "evidence" => evidence.push(json!(value)),
            // "<owner>: <what they do>"; without an owner the step is the user's.
            "step" => steps.push(match value.split_once(':') {
                Some((owner, step)) if !owner.trim().is_empty() && !step.trim().is_empty() => json!({ "owner": owner.trim(), "text": step.trim() }),
                _ => json!({ "owner": "You", "text": value.trim() }),
            }),
            "port" | "lines" | "seconds" | "since" => {
                let number: i64 = value.parse().map_err(|_| format!("{arg} needs a number"))?;
                body.insert(key.into(), json!(number));
            }
            _ => {
                body.insert(key.into(), json!(value));
            }
        }
        i += 2;
    }
    match op.as_str() {
        "request" => {
            if let Some(target) = body.remove("target") {
                body.insert("name".into(), target);
            }
            if !logs.is_empty() {
                body.insert("logs".into(), Value::Array(logs));
            }
        }
        "propose" => {
            for (field, flag) in [("environment", "--environment"), ("kind", "--kind"), ("identity", "--identity"), ("setupMode", "--setup")] {
                if !body.contains_key(field) {
                    return Err(format!("propose needs {flag}"));
                }
            }
            let mode = body["setupMode"].as_str().unwrap_or_default();
            if !SETUP_MODES.contains(&mode) {
                return Err(format!("--setup is one of {}", SETUP_MODES.join(", ")));
            }
            body.insert("steps".into(), Value::Array(steps));
        }
        "read" => {
            let Some(path) = positional.first() else { return Err("read needs a path or URL".into()) };
            body.insert("path".into(), json!(path));
        }
        "watch" => {
            if let Some(log) = logs.first() {
                body.insert("path".into(), log.clone());
            }
            if !body.contains_key("path") && !body.contains_key("command") {
                return Err("watch needs --log <path> or a command after --".into());
            }
        }
        "run" if !body.contains_key("command") => {
            if positional.is_empty() {
                return Err("run needs the command after --".into());
            }
            body.insert("command".into(), json!(positional.join(" ")));
        }
        "output" | "stop" => {
            let Some(id) = positional.first() else { return Err(format!("{op} needs the watch id")) };
            body.insert("watchId".into(), json!(id));
        }
        "status" => {
            let Some(id) = positional.first() else { return Err("status needs the approval id".into()) };
            body.insert("approvalId".into(), json!(id));
        }
        "note" => {
            if !body.contains_key("why") && !body.contains_key("missingAccess") {
                return Err("note needs --why \"<why the earlier fixes didn't hold>\" or --missing-access \"<the access you need>\"".into());
            }
            body.insert("evidence".into(), Value::Array(evidence));
        }
        _ => {}
    }
    Ok((op.clone(), Value::Object(body)))
}

fn op_url(base: &str, op: &str) -> String {
    format!("{}/{op}", base.trim_end_matches('/'))
}

/// What an answer prints.
pub(super) fn render(op: &str, result: &Value) -> ToolOutcome {
    match op {
        "targets" => {
            let mut lines = vec![format!("Mode: {}", text(result, "mode"))];
            lines.push("Computers:".into());
            for computer in result.get("computers").and_then(Value::as_array).into_iter().flatten() {
                let online = if computer.get("online") == Some(&Value::Bool(true)) { "online" } else { "offline" };
                let current = if computer.get("current") == Some(&Value::Bool(true)) { " · this run" } else { "" };
                lines.push(format!("  {} ({}) · {} {} · {online}{current}", text(computer, "name"), text(computer, "runtimeId"), text(computer, "os"), text(computer, "arch")));
            }
            lines.push("Targets:".into());
            let targets = result.get("targets").and_then(Value::as_array).cloned().unwrap_or_default();
            if targets.is_empty() {
                lines.push("  none yet: propose one with `autopilot investigate request`".into());
            }
            for target in targets {
                let logs = target.get("logs").and_then(Value::as_array).map(|logs| logs.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                let reaches = match text(&target, "kind").as_str() {
                    "system" => format!("through {} · ${}", text(&target, "environment"), text(&target, "envVar")),
                    "control_plane" => format!("control plane: read {}", control_plane_read_subjects().join(", ")),
                    "login" => format!("your {} login", text(&target, "login")),
                    _ => format!("logs: {}", if logs.is_empty() { "-".into() } else { logs }),
                };
                lines.push(format!("  {} · {} · {} · reach {} · {reaches}", text(&target, "name"), text(&target, "computer"), text(&target, "state"), text(&target, "reach")));
            }
            ToolOutcome::print(lines)
        }
        "output" => {
            let mut lines: Vec<String> = result.get("lines").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
            let next = result.get("next").and_then(Value::as_i64).unwrap_or_default();
            let state = text(result, "state");
            let reason = text(result, "reason");
            lines.push(format!("[{state}{}; next: --since {next}]", if reason.is_empty() { String::new() } else { format!(": {reason}") }));
            ToolOutcome::print(lines)
        }
        "read" | "run" => {
            let mut lines = vec![text(result, "output")];
            let detail = text(result, "detail");
            if !detail.is_empty() {
                lines.push(format!("[{detail}]"));
            }
            let hint = text(result, "hint");
            if !hint.is_empty() {
                lines.push(hint);
            }
            let failed = result.get("exitCode").and_then(Value::as_i64).is_some_and(|code| code != 0) || result.get("ran") == Some(&Value::Bool(false));
            ToolOutcome { stdout: lines, stderr: Vec::new(), code: i32::from(failed) }
        }
        "watch" => ToolOutcome::print(vec![format!("watch {}", text(result, "watchId")), text(result, "message")]),
        _ => ToolOutcome::print(vec![text(result, "message")].into_iter().filter(|line| !line.is_empty()).collect()),
    }
}

/// Run one operation, waiting for the user's decision when it asks.
pub(super) async fn run(args: &[String], base: &str, auth: &Auth, config: &ToolConfig) -> ToolOutcome {
    let (op, mut body) = match parse(args) {
        Ok(parsed) => parsed,
        Err(message) => return ToolOutcome::usage(&message),
    };
    let deadline = tokio::time::Instant::now() + Duration::from_millis(config.approval_timeout_ms.filter(|ms| *ms > 0).unwrap_or(APPROVAL_WAIT_MS));
    loop {
        let data = match post(&op_url(base, &op), auth, &body).await {
            Ok(data) => data,
            Err(message) => return ToolOutcome::fail(message),
        };
        let result = data.get("result").cloned().unwrap_or(Value::Null);
        let decision = text(&result, "decision");
        let state = text(&result, "state");
        let approval = text(&result, "approvalId");
        if decision == "deny" {
            return ToolOutcome::fail(text(&result, "message"));
        }
        if (decision != "pending" && state != "pending") || approval.is_empty() || op == "status" {
            return render(&op, &result);
        }
        eprintln!("autopilot: {} Waiting for the user's decision in Autopilot…", text(&result, "message"));
        match await_decision(&op_url(base, "status"), &approval, auth, deadline).await {
            Waited::Failed(message) => return ToolOutcome::fail(message),
            Waited::Pending(_) => {
                return ToolOutcome::fail(format!("no decision yet on {approval}; check later with `autopilot investigate status {approval}`"))
            }
            Waited::Decided(status) if text(&status, "decision") == "deny" => return ToolOutcome::fail(text(&status, "message")),
            Waited::Decided(_) => {}
        }
        if op == "request" {
            return ToolOutcome::print(vec!["The user approved the target.".into()]);
        }
        if let Some(map) = body.as_object_mut() {
            map.insert("approvalId".into(), json!(approval));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &[&str]) -> Vec<String> {
        line.iter().map(|word| (*word).to_owned()).collect()
    }

    #[test]
    fn parses_each_operation() {
        let (op, body) = parse(&words(&["request", "--target", "MyApp", "--computer", "Mac Studio", "--scope", "logs", "--log", "~/a.log", "--log", "~/b.log", "--port", "3000"])).unwrap();
        assert_eq!(op, "request");
        assert_eq!(body, json!({ "name": "MyApp", "computer": "Mac Studio", "scope": "logs", "logs": ["~/a.log", "~/b.log"], "port": 3000 }));
        let (_, body) = parse(&words(&["run", "--target", "MyApp", "--", "tail", "-n", "20", "app.log", "&&", "appctl", "restart"])).unwrap();
        assert_eq!(body["command"], "tail -n 20 app.log && appctl restart");
        let (_, body) = parse(&words(&["read", "--target", "MyApp", "--lines", "50", "app.log"])).unwrap();
        assert_eq!(body, json!({ "target": "MyApp", "lines": 50, "path": "app.log" }));
        let (_, body) = parse(&words(&["watch", "--target", "MyApp", "--log", "~/a.log", "--label", "App log", "--for", "120"])).unwrap();
        assert_eq!(body, json!({ "target": "MyApp", "path": "~/a.log", "label": "App log", "seconds": 120 }));
        let (_, body) = parse(&words(&["request", "--kind", "system", "--target", "Prod DB", "--grant", "gnt_1", "--env", "DATABASE_URL", "--scope", "failed runs"])).unwrap();
        assert_eq!(body, json!({ "kind": "system", "name": "Prod DB", "grant": "gnt_1", "envVar": "DATABASE_URL", "scope": "failed runs" }));
        let (_, body) = parse(&words(&["read", "--target", "Autopilot control plane", "checkouts"])).unwrap();
        assert_eq!(body, json!({ "target": "Autopilot control plane", "path": "checkouts" }));
        let (_, body) = parse(&words(&["output", "iwt_1", "--since", "4"])).unwrap();
        assert_eq!(body, json!({ "watchId": "iwt_1", "since": 4 }));
        let (op, body) = parse(&words(&["note", "--why", "The fix ran in the wrong process", "--evidence", "log line 1", "--evidence", "ps output"])).unwrap();
        assert_eq!(op, "note");
        assert_eq!(body, json!({ "why": "The fix ran in the wrong process", "evidence": ["log line 1", "ps output"] }));
        let (_, body) = parse(&words(&["note", "--missing-access", "the MacBook is offline"])).unwrap();
        assert_eq!(body, json!({ "missingAccess": "the MacBook is offline", "evidence": [] }));
        let (op, body) = parse(&words(&[
            "propose", "--environment", "Acme / staging", "--kind", "a Postgres database", "--identity", "autopilot-reader", "--setup", "manual",
            "--step", "DBA: create a read-only role", "--step", "share the connection string", "--found", "roles are managed in Terraform",
        ]))
        .unwrap();
        assert_eq!(op, "propose");
        assert_eq!(
            body,
            json!({
                "environment": "Acme / staging", "kind": "a Postgres database", "identity": "autopilot-reader", "setupMode": "manual",
                "discovery": "roles are managed in Terraform",
                "steps": [{ "owner": "DBA", "text": "create a read-only role" }, { "owner": "You", "text": "share the connection string" }],
            })
        );
    }

    #[test]
    fn refuses_what_it_cannot_send() {
        assert!(parse(&words(&["delete"])).is_err());
        assert!(parse(&words(&["run", "--target", "MyApp"])).is_err());
        assert!(parse(&words(&["watch", "--target", "MyApp"])).is_err());
        assert!(parse(&words(&["read", "--target"])).is_err());
        assert!(parse(&words(&["note", "--evidence", "x"])).is_err());
        assert!(parse(&words(&["propose", "--environment", "Acme", "--kind", "db", "--setup", "manual"])).is_err());
        assert!(parse(&words(&["propose", "--environment", "Acme", "--kind", "db", "--identity", "bot", "--setup", "later"])).is_err());
    }

    #[test]
    fn a_failed_command_exits_non_zero_with_its_output() {
        let outcome = render("run", &json!({ "decision": "allow", "ran": false, "exitCode": 3, "output": "boom", "detail": "Exited with status 3." }));
        assert_eq!(outcome.code, 1);
        assert_eq!(outcome.stdout, vec!["boom".to_owned(), "[Exited with status 3.]".to_owned()]);
    }
}
