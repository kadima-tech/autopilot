//! The run, build and test steps a finished task offers, from the project's
//! playbook, each with what the worker itself established: a step the worker
//! never ran is `unverified`, never reported as working. Port of
//! `apps/api/src/domain/verify-steps.ts`.

use std::collections::HashMap;
use std::sync::LazyLock;

use autopilot_contracts::command_line::split_command_line;
use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Value};

/// A tool call the worker made, as the run's events recorded it.
pub struct WorkerCommand {
    pub command: String,
    pub ok: bool,
    pub exit_code: Option<f64>,
}

struct Definition {
    id: &'static str,
    field: &'static str,
    name: &'static str,
    group: &'static str,
    service: bool,
}

const DEFINITIONS: &[Definition] = &[
    Definition { id: "run", field: "run", name: "Start app", group: "Run", service: true },
    Definition { id: "fake", field: "runFake", name: "Start app (fake data)", group: "Run", service: true },
    Definition { id: "real", field: "runReal", name: "Start app (real data)", group: "Run", service: true },
    Definition { id: "build", field: "build", name: "Build", group: "Build", service: false },
    Definition { id: "test", field: "test", name: "Test", group: "Test", service: false },
];

static DESTRUCTIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[\s:/_-])(clean|rm|reset|drop|purge|wipe|prune)([\s:/_-]|$)").expect("static pattern"));

fn squash(text: &str) -> String {
    js::trim(text).split(js::is_whitespace).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `stepEvidence`: the latest call of the command, or nothing.
pub fn step_evidence(command: &str, worker: &[WorkerCommand]) -> Value {
    let wanted = squash(command);
    let Some(ran) = worker.iter().rev().find(|call| squash(&call.command).contains(&wanted)) else {
        return json!({ "state": "unverified", "detail": "Unverified · the worker did not run this" });
    };
    match ran.exit_code {
        code if ran.ok && code.is_none_or(|code| code == 0.0) => {
            let code = code.unwrap_or(0.0);
            json!({ "state": "passed", "detail": format!("Worker passed · exit {}", js::number(code)), "exitCode": js::number_value(code) })
        }
        Some(code) => json!({ "state": "failed", "detail": format!("Worker failed · exit {}", js::number(code)), "exitCode": js::number_value(code) }),
        None => json!({ "state": "failed", "detail": "Worker failed", "exitCode": null }),
    }
}

/// `verifySteps`: one step per playbook command the project sets.
pub fn verify_steps(playbook: &HashMap<&'static str, String>, worker: &[WorkerCommand]) -> Vec<Value> {
    DEFINITIONS
        .iter()
        .filter_map(|def| {
            let command = playbook.get(def.field)?;
            let confirm = if def.service {
                Some(format!("{} keeps running until you stop it.", def.name))
            } else if DESTRUCTIVE.is_match(command) {
                Some("This command may delete files in this checkout.".to_string())
            } else if def.group == "Build" {
                Some("A build can take several minutes.".to_string())
            } else {
                None
            };
            Some(json!({
                "id": def.id,
                "name": def.name,
                "group": def.group,
                "command": command,
                "directory": ".",
                "source": "Launch configuration",
                "service": def.service,
                "confirm": confirm,
                "evidence": step_evidence(command, worker),
            }))
        })
        .collect()
}

/// `workerCommands`: the commands a run's `tool.call` events show finishing.
pub fn worker_commands(payloads: &[Value]) -> Vec<WorkerCommand> {
    payloads
        .iter()
        .filter_map(|payload| {
            let parsed;
            let payload = match payload {
                Value::String(text) => {
                    parsed = serde_json::from_str::<Value>(text).ok()?;
                    &parsed
                }
                other => other,
            };
            let payload = payload.as_object()?;
            if payload.get("phase").and_then(Value::as_str) == Some("started") {
                return None;
            }
            let args = payload.get("args");
            let command = args.and_then(|args| args.get("command")).filter(|command| !command.is_null()).or_else(|| args.and_then(|args| args.get("cmd")));
            let command = command.and_then(Value::as_str).filter(|command| !js::trim(command).is_empty())?;
            Some(WorkerCommand {
                command: command.to_string(),
                ok: payload.get("ok") != Some(&Value::Bool(false)),
                exit_code: payload.get("exitCode").and_then(Value::as_f64),
            })
        })
        .collect()
}

/// `stepArgv`: a step's command as the argv a process runs, without a shell.
pub fn step_argv(command: &str) -> Vec<String> {
    split_command_line(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::project_playbook::project_playbook;

    #[test]
    fn a_step_the_worker_did_not_run_is_unverified_and_one_it_ran_shows_its_real_exit() {
        let playbook = project_playbook(&json!({ "playbook": { "run": "pnpm dev", "build": "pnpm build", "test": "pnpm test" } }));
        let worker = worker_commands(&[
            json!({ "name": "Bash", "args": { "command": "cd app && pnpm  test" }, "ok": true, "exitCode": 0, "phase": "completed" }),
            json!({ "name": "Bash", "args": { "command": "pnpm build" }, "ok": false, "exitCode": 2, "phase": "completed" }),
            json!({ "name": "Bash", "args": { "command": "pnpm dev" }, "phase": "started" }),
        ]);
        let steps = verify_steps(&playbook, &worker);
        let ids: Vec<&str> = steps.iter().map(|step| step["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["run", "build", "test"]);
        assert_eq!(steps[2]["evidence"], json!({ "state": "passed", "detail": "Worker passed · exit 0", "exitCode": 0 }));
        assert_eq!(steps[1]["evidence"], json!({ "state": "failed", "detail": "Worker failed · exit 2", "exitCode": 2 }));
        assert_eq!(steps[0]["evidence"]["state"], "unverified");
        assert_eq!(steps[0]["confirm"], "Start app keeps running until you stop it.");
        assert_eq!(steps[1]["confirm"], "A build can take several minutes.");
        assert_eq!(steps[2]["confirm"], Value::Null);
    }

    #[test]
    fn a_destructive_command_asks_before_it_runs() {
        let steps = verify_steps(&project_playbook(&json!({ "playbook": { "build": "pnpm run build:clean" } })), &[]);
        assert_eq!(steps[0]["confirm"], "This command may delete files in this checkout.");
    }
}
