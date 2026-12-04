//! The agent's investigation tool with `AUTOPILOT_WORKER_HUB=rust`:
//! `autopilot investigate targets|request|propose|run|read|watch|output|stop|note`,
//! and the watches a run holds open. Port of the `Investigations` class in
//! `apps/api/src/domain/investigate.ts` and of `investigateTool` in
//! `commands.ts`.
//!
//! A target is a computer, an app on one, a live system reached through an
//! environment grant, one of the user's logins, or the control plane. Every
//! call is decided by the contracts' `check_investigation`, and a command runs
//! through this server's hub on that computer (`investigate.exec`), outside
//! any checkout. A watch is this process's memory: the request it sent and
//! the lines that arrived, kept on the hub (`WorkerHub::investigations`).
//! Settings › Access, the run brief's section and deciding an approval are in
//! `investigations.rs`. With `typescript` the TypeScript hub holds the
//! sockets, so the routes are forwarded and the TypeScript module answers.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use autopilot_contracts::investigate::{
    cap_investigation_output, check_investigation, control_plane_view_labels, investigation_hook_decision, investigation_login_question,
    investigation_login_target_name, investigation_logins, investigation_logins_of, investigation_rule_label, investigation_target_kind,
    investigation_target_paths, is_investigation_env_var, parse_investigation_rule, project_investigation_hook, project_investigation_mode,
    redact_secrets, InvestigationBehavior, InvestigationCheck, InvestigationCheckInput, InvestigationMode, InvestigationOp, InvestigationRule,
    CONTROL_PLANE_TARGET_NAME, CONTROL_PLANE_VIEWS, INVESTIGATION_BEHAVIORS, INVESTIGATION_CREDENTIAL_ENV, INVESTIGATION_OUTPUT_LIMIT,
    INVESTIGATION_REACHES, PROPOSE_ACCESS_COMMAND,
};
use autopilot_contracts::harness_credentials::is_credential_ciphertext;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::{node_row, stored_json, stored_object};
use crate::domain::access_grant_store::{load_grant_row, map_grant};
use crate::domain::access_grants::{self, grant_remaining_step, pick_grant, request_write_approval};
use crate::domain::agent_tools::{investigation_decision, AgentRun, Refusal, ToolAnswer};
use crate::domain::harness_credentials::runtime_vault_access;
use crate::domain::ids::new_id;
use crate::domain::investigations::{audit, names, target_cwd, targets as target_views, text};
use crate::domain::runtime_capabilities::offered_capabilities;
use crate::domain::store::append_workstream;
use crate::domain::user_computer::{user_machine, user_runtime};
use crate::domain::worker_hub::{InvestigateRequest, WorkerHub};
use crate::domain::{discovery, repeat_report};
use crate::stream;

/// `defaultComputer`'s answer when the user's computer is known but runs no worker.
const USER_COMPUTER_HAS_NO_WORKER: &str = "\u{0}user-computer-has-no-worker";
const NO_WORKER_ON_USER_COMPUTER: &str = "The user's computer runs no Autopilot worker, so nothing can run there. Ask the user to start one on it (in the checkout: `AUTOPILOT_REMOTE_URL=<control plane> AUTOPILOT_REMOTE_WORKER=1 pnpm dev`) and approve it, or to name another computer with --computer.";

const RUN_TIMEOUT_MS: u64 = 5 * 60_000;
const HOOK_TIMEOUT_MS: u64 = 30_000;
const WATCH_DEFAULT_SECONDS: f64 = 10.0 * 60.0;
const WATCH_MAX_SECONDS: f64 = 60.0 * 60.0;
/// The lines a watch keeps in memory for `output`.
const WATCH_LINES: usize = 5_000;
const READ_DEFAULT_LINES: f64 = 400.0;
/// The `runtime_id` the control-plane target keeps: it runs on no computer.
const CONTROL_PLANE_RUNTIME: &str = "control-plane";
/// Makes a Postgres session read-only, so a read that slipped past the check still cannot write.
const READ_ONLY_POSTGRES: &str = "-c default_transaction_read_only=on";
const TOOL_ERRORS_LIMIT: i64 = 50;
const WAITING: &str = "Waiting for the user's decision in Autopilot.";

/// The watches open on this server, and the runs already told that their project runs in bypass mode.
#[derive(Default)]
pub struct Watches {
    /// In the order they started, as the watching bar lists them.
    open: Mutex<Vec<Arc<Mutex<Watch>>>>,
    bypass_noted: Mutex<HashSet<String>>,
}

impl Watches {
    fn all(&self) -> Vec<Arc<Mutex<Watch>>> {
        self.open.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    }

    fn get(&self, id: &str) -> Option<Arc<Mutex<Watch>>> {
        self.all().into_iter().find(|watch| watch.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).id == id)
    }

    fn add(&self, watch: Arc<Mutex<Watch>>) {
        self.open.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(watch);
    }

    /// True the first time a run is noted.
    fn note_bypass(&self, run_id: &str) -> bool {
        self.bypass_noted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(run_id.to_string())
    }
}

/// The run a call came from, kept by a watch after the request that started it.
#[derive(Clone)]
struct RunIds {
    workstream_id: String,
    run_id: String,
    project_id: String,
}

impl RunIds {
    fn of(run: &AgentRun) -> RunIds {
        RunIds { workstream_id: run.workstream_id.clone(), run_id: run.run_id.clone(), project_id: run.project_id.clone() }
    }
}

struct Watch {
    id: String,
    request_id: String,
    run: RunIds,
    target_id: String,
    target: String,
    runtime_id: String,
    computer: String,
    stream: String,
    started_at: String,
    /// Lines kept in memory; `base` is the index of the first.
    lines: Vec<String>,
    base: usize,
    stopped: bool,
    reason: String,
    stop_requested: Option<String>,
}

#[derive(Clone, Default)]
struct Details {
    logs: Vec<String>,
    data_dir: Option<String>,
    process: Option<String>,
    port: Option<i64>,
    cwd: Option<String>,
    grant_id: Option<String>,
    environment: Option<String>,
    env_var: Option<String>,
    login: Option<String>,
}

impl Details {
    /// `parseDetails`: a stored or proposed target's details, read leniently.
    fn parse(raw: &Value) -> Details {
        let raw = match stored_json(raw) {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        let filled = |key: &str| raw.get(key).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_string);
        let port = js::to_number(raw.get("port"));
        Details {
            logs: raw
                .get("logs")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).filter(|item| !js::trim(item).is_empty()).map(str::to_string).collect())
                .unwrap_or_default(),
            data_dir: filled("dataDir"),
            process: filled("process"),
            port: (port.fract() == 0.0 && port > 0.0 && port < 65536.0).then_some(port as i64),
            cwd: filled("cwd"),
            grant_id: filled("grantId"),
            environment: filled("environment"),
            env_var: filled("envVar"),
            login: filled("login"),
        }
    }

    fn stored(&self) -> Value {
        json!({
            "logs": self.logs, "dataDir": self.data_dir, "process": self.process, "port": self.port, "cwd": self.cwd,
            "grantId": self.grant_id, "environment": self.environment, "envVar": self.env_var, "login": self.login,
        })
    }

    fn cwd(&self) -> Option<String> {
        target_cwd(self.cwd.clone(), &self.logs, self.data_dir.clone())
    }
}

/// An approved target, on the computer a call runs on.
#[derive(Clone)]
struct Target {
    row: Map<String, Value>,
    details: Details,
    runtime_id: String,
    computer: String,
    project_name: String,
}

impl Target {
    fn id(&self) -> String {
        field(&self.row, "id")
    }
    fn name(&self) -> String {
        field(&self.row, "name")
    }
    fn kind(&self) -> &'static str {
        investigation_target_kind(&field(&self.row, "kind"))
    }
}

/// `String(row.x ?? "")`.
fn field(map: &Map<String, Value>, key: &str) -> String {
    js::to_string(map.get(key).filter(|value| !value.is_null())).unwrap_or_default()
}

/// `text(body.a ?? body.b, max)`.
fn text_of(body: &Map<String, Value>, first: &str, second: &str, max: usize) -> String {
    text(body.get(first).filter(|value| !value.is_null()).or_else(|| body.get(second)), max)
}

fn ok(fields: Value) -> Result<ToolAnswer> {
    Ok(Ok(fields))
}

fn refuse(error: impl Into<String>) -> Result<ToolAnswer> {
    Ok(Err(Refusal::new(error)))
}

/// `{ decision: "pending", approvalId, message }`.
fn pending(approval_id: &str, message: &str) -> Value {
    json!({ "decision": "pending", "approvalId": approval_id, "message": message })
}

fn reaches() -> Vec<&'static str> {
    INVESTIGATION_REACHES.iter().map(|reach| reach.as_str()).collect()
}

/// What a run, watch or command on the control plane is told: it answers reads only.
fn control_plane_reads_only() -> String {
    format!("The control plane answers reads: `autopilot investigate read --target \"{CONTROL_PLANE_TARGET_NAME}\" <{}>`.", CONTROL_PLANE_VIEWS.join("|"))
}

/// A line of a control-plane view: the facts that are known, joined.
fn line(parts: &[Option<String>]) -> String {
    parts.iter().flatten().filter(|part| !js::trim(part).is_empty()).cloned().collect::<Vec<_>>().join(" · ")
}

/// A stable key for a target name, so a re-request finds the same target.
pub fn investigation_name_key(name: &str) -> String {
    let mut key = String::new();
    let mut dash = false;
    for c in name.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            key.push(c);
            dash = false;
        } else if !dash {
            key.push('-');
            dash = true;
        }
    }
    js::truncate(key.trim_matches('-'), 120)
}

/// A path for `sh`: quoted, with a leading `~/` left for the shell to expand.
fn shell_path(path: &str) -> String {
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    if path == "~" {
        return "~".into();
    }
    match path.strip_prefix("~/") {
        Some(rest) => format!("~/{}", quote(rest)),
        None => quote(path),
    }
}

fn is_url(subject: &str) -> bool {
    static URL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").expect("static pattern"));
    URL.is_match(js::trim(subject))
}

/// The command a read runs: a folder is listed, a file's tail shown, a URL fetched.
fn read_command(subject: &str, lines: i64) -> String {
    if is_url(subject) {
        return format!("curl -sS -i --max-time 20 -- {}", shell_path(js::trim(subject)));
    }
    let path = shell_path(js::trim(subject));
    format!("if [ -d {path} ]; then ls -la {path}; else tail -n {lines} {path}; fi")
}

fn watch_log_command(path: &str) -> String {
    format!("tail -n 0 -F {}", shell_path(js::trim(path)))
}

fn redact(text: &str) -> String {
    redact_secrets(text, &[])
}

fn capped(text: &str) -> String {
    cap_investigation_output(&redact(text), INVESTIGATION_OUTPUT_LIMIT)
}

/// `Math.min(Math.max(Math.floor(Number(value)) || fallback, low), high)`.
fn clamp_number(value: Option<&Value>, fallback: f64, low: f64, high: f64) -> f64 {
    let floored = js::to_number(value).floor();
    let picked = if floored.is_nan() || floored == 0.0 { fallback } else { floored };
    picked.max(low).min(high)
}

async fn append(db: &PgPool, workstream_id: &str, kind: &str, payload: Value, actor: &str) -> Result<()> {
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, workstream_id, &[(kind, payload)], actor).await?;
    tx.commit().await?;
    Ok(())
}

async fn project(db: &PgPool, project_id: &str) -> sqlx::Result<(String, Value)> {
    let row: Option<(Option<String>, Option<Value>)> = sqlx::query_as("select name, configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let (name, configuration) = row.unwrap_or((None, None));
    Ok((name.unwrap_or_else(|| project_id.to_string()), Value::Object(stored_object(configuration))))
}

async fn rows(db: &PgPool, sql: &str, binds: &[&str]) -> sqlx::Result<Vec<Map<String, Value>>> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_all(db).await?.iter().map(node_row).collect())
}

/// The rules that apply to one project on one computer: user, project and computer rules merged.
async fn applicable_rules(db: &PgPool, project_id: &str, runtime_id: &str) -> sqlx::Result<Vec<InvestigationRule>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "select behavior, pattern from investigation_rules
          where (project_id is null or project_id = $1) and (runtime_id is null or runtime_id = $2)
          order by created_at asc",
    )
    .bind(project_id)
    .bind(runtime_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(behavior, pattern)| {
            let behavior = INVESTIGATION_BEHAVIORS.iter().copied().find(|known| known.as_str() == behavior)?;
            parse_investigation_rule(&pattern)?;
            Some(InvestigationRule { behavior, pattern })
        })
        .collect())
}

/// The calls the agent's tool answers, over this server's hub.
pub struct Investigate<'a> {
    pub db: &'a PgPool,
    pub hub: &'a Arc<WorkerHub>,
}

impl Investigate<'_> {
    /// `investigateTool`: one operation for the run behind the token, refused per operation as the TypeScript tool did.
    pub async fn tool(&self, run: &AgentRun, op: &str, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let task_id = run.ws.get("project_task_id").filter(|id| js::truthy(Some(id))).map(|_| field(&run.ws, "project_task_id"));
        let answer = match op {
            "targets" => self.targets(run).await?,
            "request" => {
                let answer = self.request(run, body).await?;
                if let Some(task) = &task_id {
                    discovery::note_access_request(self.db, task, &run.workstream_id, &discovery::access_request_line(body, &answer)).await?;
                }
                answer
            }
            "propose" => {
                let answer = self.propose(run, body).await?;
                if let Some(task) = &task_id {
                    let mut asked = body.clone();
                    asked.insert("kind".into(), json!("identity"));
                    discovery::note_access_request(self.db, task, &run.workstream_id, &discovery::access_request_line(&asked, &answer)).await?;
                }
                answer
            }
            "run" => self.run(run, body).await?,
            "read" => self.read(run, body).await?,
            "watch" => self.watch(run, body).await?,
            "output" => self.output(run, body),
            "stop" => self.stop_watch(&js::to_string(body.get("watchId").filter(|id| !id.is_null())).unwrap_or_default(), false, Some(&run.workstream_id)).await?,
            "note" => self.note(run, body).await?,
            _ => Err(Refusal::new(format!("Unknown investigate operation: {op}"))),
        };
        Ok(answer)
    }

    /// `investigate targets`: the project's targets and the computers it can use.
    async fn targets(&self, run: &AgentRun) -> Result<ToolAnswer> {
        let (_, configuration) = project(self.db, &run.project_id).await?;
        let online = self.hub.online_runtime_ids();
        let runtimes = rows(self.db, "select id, name, os, arch, capabilities from runtimes where approval_state = 'approved' and removed_at is null order by name asc", &[]).await?;
        let target_rows = sqlx::query("select * from investigation_targets where project_id = $1 and state <> 'revoked' order by created_at asc")
            .bind(&run.project_id)
            .fetch_all(self.db)
            .await?;
        let user = user_runtime(self.db).await?;
        let computers: Vec<Value> = runtimes
            .iter()
            .map(|row| {
                let id = field(row, "id");
                let capabilities = stored_object(row.get("capabilities").cloned());
                json!({
                    "runtimeId": id,
                    "name": row.get("name").filter(|name| !name.is_null()).map_or(id.clone(), |_| field(row, "name")),
                    "os": row.get("os").cloned().unwrap_or(Value::Null),
                    "arch": row.get("arch").cloned().unwrap_or(Value::Null),
                    "online": online.contains(&id),
                    "commit": capabilities.get("commit").filter(|commit| commit.is_string()).cloned().unwrap_or(Value::Null),
                    "current": Some(&id) == run.runtime_id.as_ref(),
                    "user": user.as_ref().is_some_and(|(user, _)| *user == id),
                })
            })
            .collect();
        ok(json!({
            "mode": project_investigation_mode(&configuration).as_str(),
            "userComputer": user.map(|(id, name)| json!({ "runtimeId": id, "name": name })),
            "computers": computers,
            "targets": target_views(self.db, &target_rows).await?,
        }))
    }

    /// The computer a request means when it names none: the one the user is
    /// working from, else the one this run is on.
    async fn default_computer(&self, run: &AgentRun) -> Result<String> {
        if let Some((id, _)) = user_runtime(self.db).await? {
            return Ok(id);
        }
        // The user's computer is known but runs no worker: never quietly use another one.
        if !user_machine(self.db).await?.is_empty() {
            return Ok(USER_COMPUTER_HAS_NO_WORKER.into());
        }
        Ok(run.runtime_id.clone().unwrap_or_default())
    }

    /// The computer a body names, else the default one.
    async fn wanted_computer(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<std::result::Result<(String, String), String>> {
        let named = text(body.get("computer"), 200);
        let value = if named.is_empty() { self.default_computer(run).await? } else { named };
        self.resolve_computer(&value, run).await
    }

    /// An approved computer, by id or name.
    async fn resolve_computer(&self, value: &str, run: &AgentRun) -> Result<std::result::Result<(String, String), String>> {
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("select id, name from runtimes where approval_state = 'approved' and removed_at is null order by name asc").fetch_all(self.db).await?;
        if value == USER_COMPUTER_HAS_NO_WORKER {
            return Ok(Err(NO_WORKER_ON_USER_COMPUTER.into()));
        }
        let wanted = js::trim(value).to_lowercase();
        if wanted.is_empty() {
            if let [(id, name)] = rows.as_slice() {
                return Ok(Ok((id.clone(), name.clone().unwrap_or_else(|| id.clone()))));
            }
            let names = rows.iter().map(|(id, name)| format!("{} ({id})", name.as_deref().unwrap_or("null"))).collect::<Vec<_>>().join(", ");
            let names = if names.is_empty() { "no computer is approved yet".to_string() } else { names };
            let on = run.runtime_id.as_ref().map(|id| format!("; this run is on {id}")).unwrap_or_default();
            return Ok(Err(format!("Name the computer with --computer: {names}. `autopilot investigate targets` lists them{on}.")));
        }
        let found = rows.iter().find(|(id, name)| id.to_lowercase() == wanted || name.as_deref().unwrap_or_default().to_lowercase() == wanted);
        Ok(match found {
            Some((id, name)) => Ok((id.clone(), name.clone().unwrap_or_else(|| id.clone()))),
            None => Err(format!("No approved computer is called {value}. `autopilot investigate targets` lists them.")),
        })
    }

    /// The approved and waiting targets of this project by name key, newest first.
    async fn live_targets(&self, project_id: &str, key: &str) -> sqlx::Result<Vec<Map<String, Value>>> {
        rows(
            self.db,
            "select * from investigation_targets where project_id = $1 and name_key = $2 and state <> 'revoked' order by created_at desc",
            &[project_id, key],
        )
        .await
    }

    /// `investigate request`: propose a target; the user approves it once, with a reach.
    async fn request(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let kind_wanted = text(body.get("kind"), 40).replace('-', "_");
        match kind_wanted.as_str() {
            "control_plane" => return self.request_control_plane(run, body).await,
            "system" => return self.request_system(run, body).await,
            "login" => {
                let login = text_of(body, "login", "target", 40).to_lowercase();
                let login = login.strip_suffix(" login").unwrap_or(&login).to_string();
                let logins = investigation_logins();
                if !logins.contains(&login) {
                    return refuse(format!("Name the login with --login: {}.", logins.join(", ")));
                }
                let computer = match self.wanted_computer(run, body).await? {
                    Ok(computer) => computer,
                    Err(error) => return refuse(error),
                };
                return self.request_login(run, &login, &computer, &text(body.get("scope"), 2000)).await;
            }
            _ => {}
        }
        let name = text_of(body, "name", "target", 200);
        if name.is_empty() {
            return refuse("A target needs a name, such as \"MyApp (dev build)\".");
        }
        let scope = text(body.get("scope"), 2000);
        if scope.is_empty() {
            return refuse("Say what you want to investigate and why (--scope).");
        }
        let (computer_id, computer_name) = match self.wanted_computer(run, body).await? {
            Ok(computer) => computer,
            Err(error) => return refuse(error),
        };
        let kind = if kind_wanted == "computer" { "computer" } else { "app" };
        let logs: Vec<Value> = match body.get("logs") {
            Some(Value::Array(items)) => items.clone(),
            Some(Value::String(log)) => vec![json!(log)],
            _ => Vec::new(),
        };
        let logs: Vec<String> = logs.iter().map(|item| text(Some(item), 1000)).filter(|log| !log.is_empty()).take(20).collect();
        let details = Details::parse(&json!({
            "logs": logs, "dataDir": text(body.get("dataDir"), 1000), "process": text(body.get("process"), 200),
            "port": body.get("port"), "cwd": text(body.get("cwd"), 1000),
        }));
        let key = investigation_name_key(&name);
        let existing = self.live_targets(&run.project_id, &key).await?;
        let state = |row: &Map<String, Value>| field(row, "state");
        if let Some(covering) = existing.iter().find(|row| state(row) == "approved" && (field(row, "reach") == "project" || field(row, "runtime_id") == computer_id)) {
            return ok(json!({ "state": "approved", "targetId": field(covering, "id"), "message": format!("{name} on {computer_name} is already approved; read and run against it.") }));
        }
        if let Some(waiting) = existing.iter().find(|row| state(row) == "awaiting_approval" && field(row, "runtime_id") == computer_id && js::truthy(row.get("approval_id"))) {
            return ok(json!({ "state": "pending", "targetId": field(waiting, "id"), "approvalId": field(waiting, "approval_id"), "message": "Waiting for the user to approve this target." }));
        }
        let target_id = new_id("itg");
        let approval_id = new_id("apv");
        let (project_name, _) = project(self.db, &run.project_id).await?;
        let mut tx = self.db.begin().await?;
        sqlx::query(
            "insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, approval_id, requested_by_run)
             values ($1,$2,$3,$4,$5,$6,$7,$8::jsonb,$9,$10)",
        )
        .bind(&target_id)
        .bind(&run.project_id)
        .bind(&name)
        .bind(&key)
        .bind(kind)
        .bind(&computer_id)
        .bind(&scope)
        .bind(details.stored())
        .bind(&approval_id)
        .bind(&run.run_id)
        .execute(&mut *tx)
        .await?;
        let mut facts = vec![format!("{name} · {computer_name} · {project_name}"), scope.clone()];
        facts.extend(details.logs.iter().map(|log| format!("Log: {log}")));
        facts.extend(details.data_dir.iter().map(|dir| format!("Data folder: {dir}")));
        facts.extend(details.process.iter().map(|process| format!("Process: {process}")));
        facts.extend(details.port.iter().map(|port| format!("Port: {port}")));
        facts.push("Approving keeps reads inside this target for later runs. Other commands still follow your rules.".into());
        let scope_json = json!({
            "targetId": target_id, "target": name, "kind": kind, "computerId": computer_id, "computer": computer_name, "project": project_name,
            "scope": scope, "logs": details.logs, "dataDir": details.data_dir, "process": details.process, "port": details.port,
            "reaches": reaches(), "reach": "computer", "approveLabel": "Approve", "declineLabel": "Decline", "alwaysAsk": true,
        });
        access_grants::insert_approval(&mut tx, run, &approval_id, "investigate_target", "Approve investigation target", &facts.join("\n"), scope_json).await?;
        tx.commit().await?;
        ok(json!({ "state": "pending", "targetId": target_id, "approvalId": approval_id, "message": "Waiting for the user to approve this target in Autopilot." }))
    }

    /// `investigate request --kind system`: a database, an API or a deployment,
    /// reached through a ready grant, whose identity approval is the read approval.
    async fn request_system(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let name = text_of(body, "name", "target", 200);
        if name.is_empty() {
            return refuse("A live-system target needs a name, such as \"Production database\".");
        }
        let scope = text(body.get("scope"), 2000);
        if scope.is_empty() {
            return refuse("Say what you want to investigate and why (--scope).");
        }
        let named = text_of(body, "grantId", "grant", 200);
        let mut conn = self.db.acquire().await?;
        let mut row = None;
        if !named.is_empty() {
            let selector = Map::from_iter([("grantId".to_string(), json!(named))]);
            row = pick_grant(&mut conn, run, &selector).await?;
        }
        if row.is_none() {
            let environment = body.get("environment").filter(|value| !value.is_null()).or_else(|| body.get("grant")).cloned().unwrap_or(Value::Null);
            let selector = Map::from_iter([("environment".to_string(), environment)]);
            row = pick_grant(&mut conn, run, &selector).await?;
        }
        drop(conn);
        let Some(row) = row else {
            return Ok(Err(Refusal::needs(
                format!("No environment grant of this project matches --grant. Propose an agent identity for it first, then request the system again once the user has set it up; the user's own login is never used for a grant:\n  {PROPOSE_ACCESS_COMMAND}"),
                "Propose an agent identity for this environment",
            )));
        };
        let grant = map_grant(&row)?;
        if grant.state != "ready" {
            let remaining = grant_remaining_step(&grant);
            return Ok(Err(Refusal::needs(format!("{}. Remaining: {remaining}", grant.state_label), remaining)));
        }
        let env_var = Some(text_of(body, "envVar", "env", 64)).filter(|name| !name.is_empty()).unwrap_or_else(|| INVESTIGATION_CREDENTIAL_ENV.into());
        if !is_investigation_env_var(&env_var) {
            return refuse(format!("--env names the variable the credential is put in, in capitals, such as DATABASE_URL (not {env_var})."));
        }
        let (computer_id, _) = match self.wanted_computer(run, body).await? {
            Ok(computer) => computer,
            Err(error) => return refuse(error),
        };
        let key = investigation_name_key(&name);
        let details = Details { grant_id: Some(grant.id.clone()), environment: Some(grant.environment.clone()), env_var: Some(env_var.clone()), ..Details::default() };
        let existing = self.live_targets(&run.project_id, &key).await?;
        if let Some(existing) = existing.iter().find(|row| field(row, "state") == "approved" && field(row, "kind") == "system") {
            sqlx::query("update investigation_targets set details = $2::jsonb, scope = $3 where id = $1")
                .bind(field(existing, "id"))
                .bind(details.stored())
                .bind(&scope)
                .execute(self.db)
                .await?;
            return ok(json!({ "state": "approved", "targetId": field(existing, "id"), "message": format!("{name} is approved through {}; read and run against it.", grant.environment) }));
        }
        let target_id = new_id("itg");
        let approved_by = grant.approved_by.clone().unwrap_or_else(|| "grant".into());
        sqlx::query(
            "insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, reach, state, requested_by_run, approved_by, approved_at)
             values ($1,$2,$3,$4,'system',$5,$6,$7::jsonb,'project','approved',$8,$9,now())",
        )
        .bind(&target_id)
        .bind(&run.project_id)
        .bind(&name)
        .bind(&key)
        .bind(&computer_id)
        .bind(&scope)
        .bind(details.stored())
        .bind(&run.run_id)
        .bind(&approved_by)
        .execute(self.db)
        .await?;
        audit(self.db, "investigation.target.approve", "investigation_target", &target_id, &name, &approved_by, json!({ "reach": "project", "grantId": grant.id })).await;
        let message = format!("Live system {name} · through {} ({}) · reads retained with the grant, every write asks.", grant.environment, grant.identity);
        append(self.db, &run.workstream_id, "run.progress", json!({ "runId": run.run_id, "message": message }), "system").await?;
        ok(json!({
            "state": "approved",
            "targetId": target_id,
            "message": format!("{name} is approved through the grant for {}. Each command gets its credential in ${env_var}; read-only queries run without asking, writes ask the user each time.", grant.environment),
        }))
    }

    /// `investigate propose`: an agent identity for an environment no grant covers yet.
    /// Nothing waits here, since setup can take a person's time.
    async fn propose(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let input: Map<String, Value> =
            ["environment", "kind", "identity", "setupMode", "steps", "discovery"].iter().filter_map(|key| body.get(*key).map(|value| (key.to_string(), value.clone()))).collect();
        let proposed = match access_grants::propose_access(self.db, run, &input).await? {
            Ok(proposed) => proposed,
            Err(refusal) => return refuse(refusal.error),
        };
        let grant_id = proposed.pointer("/grant/id").and_then(Value::as_str).unwrap_or_default().to_string();
        let Some(row) = load_grant_row(self.db, &grant_id).await? else { return refuse("Unknown grant") };
        let grant = map_grant(&row)?;
        let approval_id = proposed.get("approvalId").and_then(Value::as_str).map(str::to_string);
        let reach = format!("autopilot investigate request --kind system --target \"<name>\" --grant {} --scope \"<what and why>\"", grant.id);
        let message = if grant.state == "ready" {
            format!("{} for {} is already set up. Reach it with: {reach}", grant.identity, grant.environment)
        } else {
            format!(
                "{} {} for {} ({}, {}). Remaining: {}. Once the user has set it up, reach it with: {reach}",
                if approval_id.is_some() { "Asked the user to approve" } else { "Already proposed:" },
                grant.identity,
                grant.environment,
                grant.id,
                grant.state_label,
                grant_remaining_step(&grant),
            )
        };
        // No `state`/`decision` keys: the command must not wait on this answer.
        let mut answer = json!({ "grantId": grant.id, "grantState": grant.state });
        if let Some(id) = approval_id {
            answer["proposalId"] = json!(id);
        }
        answer["message"] = json!(message);
        ok(answer)
    }

    /// `investigate request --kind control-plane`: the Autopilot control plane, approved once.
    async fn request_control_plane(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let scope = text(body.get("scope"), 2000);
        if scope.is_empty() {
            return refuse("Say what you want to look at in the control plane and why (--scope).");
        }
        let name = CONTROL_PLANE_TARGET_NAME;
        let key = investigation_name_key(name);
        let existing = self.live_targets(&run.project_id, &key).await?;
        if let Some(approved) = existing.iter().find(|row| field(row, "state") == "approved") {
            return ok(json!({ "state": "approved", "targetId": field(approved, "id"), "message": format!("{name} is approved; read {}.", CONTROL_PLANE_VIEWS.join(", ")) }));
        }
        if let Some(waiting) = existing.iter().find(|row| field(row, "state") == "awaiting_approval" && js::truthy(row.get("approval_id"))) {
            return ok(json!({ "state": "pending", "targetId": field(waiting, "id"), "approvalId": field(waiting, "approval_id"), "message": "Waiting for the user to approve this target." }));
        }
        let target_id = new_id("itg");
        let approval_id = new_id("apv");
        let (project_name, _) = project(self.db, &run.project_id).await?;
        let mut tx = self.db.begin().await?;
        sqlx::query(
            "insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, reach, approval_id, requested_by_run)
             values ($1,$2,$3,$4,'control_plane',$5,$6,'{}'::jsonb,'project',$7,$8)",
        )
        .bind(&target_id)
        .bind(&run.project_id)
        .bind(name)
        .bind(&key)
        .bind(CONTROL_PLANE_RUNTIME)
        .bind(&scope)
        .bind(&approval_id)
        .bind(&run.run_id)
        .execute(&mut *tx)
        .await?;
        let labels = control_plane_view_labels();
        let mut facts = vec![format!("{name} · {project_name}"), scope.clone()];
        facts.extend(CONTROL_PLANE_VIEWS.iter().map(|view| format!("Reads: {}", labels.get(view).copied().unwrap_or_default())));
        facts.push("Approving keeps these reads for later runs in this project. The control plane changes nothing through them.".into());
        let scope_json = json!({
            "targetId": target_id, "target": name, "kind": "control_plane", "computer": "Control plane", "project": project_name, "scope": scope,
            "reaches": [], "reach": "project", "approveLabel": "Approve", "declineLabel": "Decline", "alwaysAsk": true,
        });
        access_grants::insert_approval(&mut tx, run, &approval_id, "investigate_target", "Approve investigation target", &facts.join("\n"), scope_json).await?;
        tx.commit().await?;
        ok(json!({ "state": "pending", "targetId": target_id, "approvalId": approval_id, "message": "Waiting for the user to approve the control plane as a target in Autopilot." }))
    }

    /// The first use of one of the user's logins on a computer asks: a `login`
    /// target, approved with a reach. Later reads through it don't ask.
    async fn request_login(&self, run: &AgentRun, login: &str, (computer_id, computer_name): &(String, String), why: &str) -> Result<ToolAnswer> {
        let name = investigation_login_target_name(login);
        let key = investigation_name_key(&name);
        let existing = self.live_targets(&run.project_id, &key).await?;
        if let Some(covering) = existing.iter().find(|row| field(row, "state") == "approved" && (field(row, "reach") == "project" || field(row, "runtime_id") == *computer_id)) {
            return ok(json!({ "state": "approved", "targetId": field(covering, "id"), "message": format!("Your {login} login on {computer_name} is approved.") }));
        }
        if let Some(waiting) = existing.iter().find(|row| field(row, "state") == "awaiting_approval" && field(row, "runtime_id") == *computer_id && js::truthy(row.get("approval_id"))) {
            return ok(json!({
                "state": "pending", "targetId": field(waiting, "id"), "approvalId": field(waiting, "approval_id"),
                "message": format!("Waiting for the user to approve using their {login} login on {computer_name}."),
            }));
        }
        let target_id = new_id("itg");
        let approval_id = new_id("apv");
        let (project_name, _) = project(self.db, &run.project_id).await?;
        let scope = if why.is_empty() { format!("Commands that use {login}") } else { why.to_string() };
        let mut tx = self.db.begin().await?;
        sqlx::query(
            "insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, approval_id, requested_by_run)
             values ($1,$2,$3,$4,'login',$5,$6,$7::jsonb,$8,$9)",
        )
        .bind(&target_id)
        .bind(&run.project_id)
        .bind(&name)
        .bind(&key)
        .bind(computer_id)
        .bind(&scope)
        .bind(json!({ "login": login }))
        .bind(&approval_id)
        .bind(&run.run_id)
        .execute(&mut *tx)
        .await?;
        let question = investigation_login_question(login, computer_name);
        let facts = [
            format!("{name} · {computer_name} · {project_name}"),
            scope.clone(),
            format!("{question}. Commands run through the worker on {computer_name} under that login; it is never copied or stored."),
            "Approving lets later reads through it run without asking. Every write through it still asks.".into(),
        ];
        let scope_json = json!({
            "targetId": target_id, "target": name, "kind": "login", "login": login, "computerId": computer_id, "computer": computer_name,
            "project": project_name, "scope": scope, "reaches": reaches(), "reach": "computer", "approveLabel": "Allow this login",
            "declineLabel": "Decline", "alwaysAsk": true,
        });
        access_grants::insert_approval(&mut tx, run, &approval_id, "investigate_target", &question, &facts.join("\n"), scope_json).await?;
        tx.commit().await?;
        ok(json!({
            "state": "pending", "targetId": target_id, "approvalId": approval_id,
            "message": format!("This is the first use of the user's {login} login on {computer_name}; waiting for their approval in Autopilot."),
        }))
    }

    /// The approved target a call names, on the computer it runs on.
    async fn resolve_target(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<std::result::Result<Target, String>> {
        let wanted = text(body.get("target"), 200);
        if wanted.is_empty() {
            return Ok(Err("Name the target with --target. `autopilot investigate targets` lists them; `investigate request` proposes one.".into()));
        }
        let found = rows(
            self.db,
            "select * from investigation_targets where project_id = $1 and (id = $2 or name_key = $3) and state <> 'revoked' order by created_at desc",
            &[&run.project_id, &wanted, &investigation_name_key(&wanted)],
        )
        .await?;
        let approved: Vec<&Map<String, Value>> = found.iter().filter(|row| field(row, "state") == "approved").collect();
        let Some(first) = approved.first() else {
            return Ok(Err(if found.iter().any(|row| field(row, "state") == "awaiting_approval") {
                format!("{wanted} is waiting for the user's approval.")
            } else {
                format!("No approved target is called {wanted} in this project. Propose it with `autopilot investigate request`.")
            }));
        };
        let computer_wanted = text(body.get("computer"), 200);
        let kind = investigation_target_kind(&field(first, "kind"));
        if kind == "control_plane" {
            let (project_name, _) = project(self.db, &run.project_id).await?;
            let details = Details::parse(first.get("details").unwrap_or(&Value::Null));
            return Ok(Ok(Target { row: (*first).clone(), details, runtime_id: CONTROL_PLANE_RUNTIME.into(), computer: "Control plane".into(), project_name }));
        }
        // A live system is reached from the user's computer (their logins are there), unless the agent names one.
        let reach_from = if kind == "system" && computer_wanted.is_empty() { self.default_computer(run).await? } else { String::new() };
        if reach_from == USER_COMPUTER_HAS_NO_WORKER {
            return Ok(Err(NO_WORKER_ON_USER_COMPUTER.into()));
        }
        let mut runtime_id = if reach_from.is_empty() { field(first, "runtime_id") } else { reach_from };
        if !computer_wanted.is_empty() {
            match self.resolve_computer(&computer_wanted, run).await? {
                Ok((id, _)) => runtime_id = id,
                Err(error) => return Ok(Err(error)),
            }
        }
        let row = approved.iter().find(|row| field(row, "runtime_id") == runtime_id).or_else(|| approved.iter().find(|row| field(row, "reach") == "project"));
        let mut ids = vec![runtime_id.clone()];
        ids.extend(approved.iter().map(|row| field(row, "runtime_id")));
        ids.dedup();
        let computers = names(self.db, "runtimes", ids).await?;
        let Some(row) = row else {
            let approved_on = approved.iter().map(|row| computers.get(&field(row, "runtime_id")).cloned().unwrap_or_default()).collect::<Vec<_>>().join(", ");
            let here = computers.get(&runtime_id).cloned().unwrap_or_else(|| runtime_id.clone());
            return Ok(Err(format!("{wanted} is approved for {approved_on} only. Request it for {here} with `autopilot investigate request`.")));
        };
        let (project_name, _) = project(self.db, &run.project_id).await?;
        let details = Details::parse(row.get("details").unwrap_or(&Value::Null));
        let computer = computers.get(&runtime_id).cloned().unwrap_or_else(|| runtime_id.clone());
        Ok(Ok(Target { row: (*row).clone(), details, runtime_id, computer, project_name }))
    }

    /// Decide a call: the rules that apply, the project's mode and, for a command, its hook.
    async fn decide(&self, run: &AgentRun, target: &Target, op: InvestigationOp, subject: &str, command: bool) -> Result<(InvestigationCheck, InvestigationMode)> {
        let (_, configuration) = project(self.db, &run.project_id).await?;
        let mode = project_investigation_mode(&configuration);
        let rules = applicable_rules(self.db, &run.project_id, &target.runtime_id).await?;
        let mut hook = None;
        if let Some(hook_command) = project_investigation_hook(&configuration).filter(|_| command) {
            let cwd = target.details.cwd();
            let answer = self
                .hub
                .investigate_exec(InvestigateRequest {
                    runtime_id: &target.runtime_id,
                    command: &hook_command,
                    cwd: cwd.as_deref(),
                    timeout_ms: HOOK_TIMEOUT_MS,
                    stream: false,
                    env: Some(json!({ "AUTOPILOT_INVESTIGATE_COMMAND": subject, "AUTOPILOT_INVESTIGATE_TARGET": target.name() })),
                    credentials: Vec::new(),
                    request_id: None,
                    progress: None,
                })
                .await;
            let exit = answer.exit_code.as_ref().and_then(Value::as_f64).map(|code| if code.fract() == 0.0 { code as i64 } else { -1 });
            hook = Some(investigation_hook_decision(exit));
        }
        let check = check_investigation(&InvestigationCheckInput {
            op,
            subject: subject.to_string(),
            rules,
            mode,
            scope: investigation_target_paths(&target.details.logs, target.details.data_dir.as_deref()),
            cwd: target.details.cwd(),
            hook,
            live_system: target.kind() == "system",
        });
        Ok((check, mode))
    }

    /// An approval this run holds for exactly this call, used once.
    async fn consume_approval(&self, run: &AgentRun, approval_id: &str, target_id: &str, op: &str, subject: &str) -> Result<&'static str> {
        let row: Option<(Option<String>, Option<Value>)> = sqlx::query_as("select status, scope from approvals where id = $1 and run_id = $2 and action = 'investigate_command'")
            .bind(approval_id)
            .bind(&run.run_id)
            .fetch_optional(self.db)
            .await?;
        let Some((status, scope)) = row else { return Ok("missing") };
        let scope = stored_object(scope);
        if !binds(&scope, target_id, op, subject) || scope.get("used") == Some(&Value::Bool(true)) {
            return Ok("missing");
        }
        match status.as_deref() {
            Some("approved") => {}
            Some("pending") => return Ok("pending"),
            _ => return Ok("denied"),
        }
        sqlx::query("update approvals set scope = scope || '{\"used\": true}'::jsonb where id = $1").bind(approval_id).execute(self.db).await?;
        Ok("approved")
    }

    /// Ask the user about one call, beside the command in the run's conversation.
    async fn ask(&self, run: &AgentRun, target: &Target, op: &str, subject: &str, check: &InvestigationCheck, mode: InvestigationMode) -> Result<ToolAnswer> {
        if let Some(waiting) = self.pending_approval(run, "investigate_command", &target.id(), op, subject).await? {
            return ok(pending(&waiting, WAITING));
        }
        let approval_id = new_id("apv");
        let logins = investigation_logins_of(subject);
        let mut detail = vec![format!("{} · {} · {} · {}", target.name(), target.computer, target.project_name, mode.label()), subject.to_string()];
        detail.extend(check.parts.iter().map(|part| {
            let word = match part.decision {
                InvestigationBehavior::Allow => "Allow",
                InvestigationBehavior::Deny => "Deny",
                InvestigationBehavior::Ask => "Ask",
            };
            format!("{word} {} · {}", part.text, part.reason)
        }));
        let title = if check.write {
            format!("Approve one write{}", if logins.is_empty() { String::new() } else { format!(" · your {} login", logins.join(", ")) })
        } else if op == "read" {
            "Approve a read".into()
        } else {
            "Approve a command".into()
        };
        let mut scope = json!({
            "targetId": target.id(), "target": target.name(), "computerId": target.runtime_id, "computer": target.computer,
            "project": target.project_name, "mode": mode.as_str(), "modeLabel": mode.label(), "op": op, "command": subject,
            "parts": check.parts, "prefix": check.prefix, "prefixLabel": check.prefix.as_deref().map(investigation_rule_label),
            "reaches": reaches(), "reach": "computer",
        });
        if check.write {
            scope["write"] = json!(true);
        }
        if !logins.is_empty() {
            scope["logins"] = json!(logins);
        }
        scope["approveLabel"] = json!(if check.write { "Yes, this one write" } else { "Yes" });
        scope["declineLabel"] = json!("No, tell the agent what to do instead");
        scope["alwaysAsk"] = json!(true);
        let mut tx = self.db.begin().await?;
        access_grants::insert_approval(&mut tx, run, &approval_id, "investigate_command", &title, &detail.join("\n"), scope).await?;
        tx.commit().await?;
        ok(json!({ "decision": "pending", "approvalId": approval_id, "parts": check.parts, "prefix": check.prefix, "message": "This needs the user's decision in Autopilot." }))
    }

    /// A pending approval of this run bound to exactly this call.
    async fn pending_approval(&self, run: &AgentRun, action: &str, target_id: &str, op: &str, subject: &str) -> sqlx::Result<Option<String>> {
        let rows: Vec<(String, Option<Value>)> = sqlx::query_as("select id, scope from approvals where run_id = $1 and action = $2 and status = 'pending'")
            .bind(&run.run_id)
            .bind(action)
            .fetch_all(self.db)
            .await?;
        Ok(rows.into_iter().find(|(_, scope)| binds(&stored_object(scope.clone()), target_id, op, subject)).map(|(id, _)| id))
    }

    /// The gate every call goes through: allowed, asked, or refused.
    async fn gate(&self, run: &AgentRun, target: &Target, op: InvestigationOp, subject: &str, approval_id: &str, command: bool) -> Result<Gate> {
        let op_name = if op == InvestigationOp::Read { "read" } else { "run" };
        let (check, mode) = self.decide(run, target, op, subject, command).await?;
        if check.decision == InvestigationBehavior::Deny {
            let why = check.parts.iter().find(|part| part.decision == InvestigationBehavior::Deny);
            let message = format!(
                "Denied: {} ({}{}). No approval can allow it; the user changes the rule in Settings › Access if it should run.",
                why.map_or(subject, |part| part.text.as_str()),
                why.map_or("a deny rule", |part| part.reason.as_str()),
                why.and_then(|part| part.rule.as_ref()).map(|rule| format!(" {rule}")).unwrap_or_default(),
            );
            record(self.db, self.hub, &RunIds::of(run), target, op_name, subject, mode, InvestigationBehavior::Deny, Outcome { ok: false, output: message.clone(), exit_code: None }).await?;
            return Ok(Gate::Stop(Ok(json!({ "decision": "deny", "message": message }))));
        }
        let system = target.kind() == "system";
        // The first use of each of the user's logins on this computer asks; a grant is its own identity.
        if command && !system {
            for login in investigation_logins_of(subject) {
                let asked = self.request_login(run, &login, &(target.runtime_id.clone(), target.computer.clone()), "").await?;
                match asked {
                    Ok(fields) if fields["state"] == "approved" => continue,
                    Err(refusal) => return Ok(Gate::Stop(Err(refusal))),
                    Ok(fields) => {
                        return Ok(Gate::Stop(Ok(json!({ "decision": "pending", "approvalId": fields["approvalId"], "login": login, "message": fields["message"] }))));
                    }
                }
            }
        }
        if check.decision == InvestigationBehavior::Ask && check.write && system {
            return self.live_write_gate(run, target, op_name, subject, approval_id, &check, mode).await;
        }
        if check.decision == InvestigationBehavior::Ask {
            if !approval_id.is_empty() {
                match self.consume_approval(run, approval_id, &target.id(), op_name, subject).await? {
                    "approved" => return Ok(Gate::Go { mode, decision: InvestigationBehavior::Ask, write: check.write }),
                    "pending" => return Ok(Gate::Stop(Ok(pending(approval_id, WAITING)))),
                    "denied" => return Ok(Gate::Stop(investigation_decision(self.db, &run.run_id, approval_id).await?)),
                    _ => {}
                }
            }
            return Ok(Gate::Stop(self.ask(run, target, op_name, subject, &check, mode).await?));
        }
        Ok(Gate::Go { mode, decision: InvestigationBehavior::Allow, write: false })
    }

    /// A write through a live-system target's grant: an `access_write` approval
    /// bound to this target and exact command, used once.
    #[allow(clippy::too_many_arguments)]
    async fn live_write_gate(&self, run: &AgentRun, target: &Target, op: &str, subject: &str, approval_id: &str, check: &InvestigationCheck, mode: InvestigationMode) -> Result<Gate> {
        let target_id = target.id();
        let waiting_write = "Waiting for the user's decision on this write in Autopilot.";
        if !approval_id.is_empty() {
            let row: Option<(Option<String>, Option<Value>)> = sqlx::query_as("select status, scope from approvals where id = $1 and run_id = $2 and action = 'access_write'")
                .bind(approval_id)
                .bind(&run.run_id)
                .fetch_optional(self.db)
                .await?;
            if let Some((status, _)) = row.filter(|(_, scope)| binds(&stored_object(scope.clone()), &target_id, op, subject)) {
                if status.as_deref() == Some("pending") {
                    return Ok(Gate::Stop(Ok(pending(approval_id, waiting_write))));
                }
                if status.as_deref() != Some("approved") {
                    return Ok(Gate::Stop(investigation_decision(self.db, &run.run_id, approval_id).await?));
                }
                if let Err(refusal) = access_grants::authorize_write(self.db, run, approval_id).await? {
                    return Ok(Gate::Stop(Err(Refusal::new(refusal.error))));
                }
                return Ok(Gate::Go { mode, decision: InvestigationBehavior::Ask, write: true });
            }
        }
        if let Some(waiting) = self.pending_approval(run, "access_write", &target_id, op, subject).await? {
            return Ok(Gate::Stop(Ok(pending(&waiting, waiting_write))));
        }
        let row = match &target.details.grant_id {
            Some(id) => load_grant_row(self.db, id).await?,
            None => None,
        };
        let Some(row) = row else { return Ok(Gate::Stop(Err(Refusal::new(format!("The grant behind {} no longer exists.", target.name()))))) };
        let grant = map_grant(&row)?;
        if grant.state != "ready" {
            return Ok(Gate::Stop(Err(Refusal::needs(format!("{}. A write needs a ready grant.", grant.state_label), grant_remaining_step(&grant)))));
        }
        let extra = Map::from_iter([
            ("targetId".to_string(), json!(target_id)),
            ("op".to_string(), json!(op)),
            ("command".to_string(), json!(subject)),
            ("computerId".to_string(), json!(target.runtime_id)),
            ("computer".to_string(), json!(target.computer)),
            ("investigation".to_string(), json!(true)),
            ("parts".to_string(), json!(check.parts)),
        ]);
        let mut tx = self.db.begin().await?;
        let id = request_write_approval(&mut tx, run, &grant, &format!("{} · {}", target.name(), target.computer), subject, extra).await?;
        tx.commit().await?;
        Ok(Gate::Stop(Ok(json!({
            "decision": "pending", "approvalId": id, "write": true, "parts": check.parts,
            "message": "This writes to a live system, so the user approves it once in Autopilot. Run the same command with --approval <id> after they do.",
        }))))
    }

    /// What a command on this target runs with: for a live system, its grant's
    /// credential (checked on every call) and, for a read, a read-only Postgres session.
    async fn exec_options(&self, target: &Target, write: bool) -> Result<std::result::Result<ExecOptions, Refusal>> {
        if target.kind() != "system" {
            return Ok(Ok(ExecOptions::default()));
        }
        let row = match &target.details.grant_id {
            Some(id) => load_grant_row(self.db, id).await?,
            None => None,
        };
        let row = row.filter(|row| row.try_get::<String, _>("project_id").ok() == Some(field(&target.row, "project_id")));
        let Some(row) = row else { return Ok(Err(Refusal::new(format!("The grant behind {} no longer exists.", target.name())))) };
        let grant = map_grant(&row)?;
        if grant.state != "ready" {
            let remaining = grant_remaining_step(&grant);
            return Ok(Err(Refusal::needs(format!("{}: {}. Remaining: {remaining}", grant.environment, grant.state_label), remaining)));
        }
        let ciphertext = row.try_get::<Option<Value>, _>("ciphertext")?.map(|value| stored_json(&value)).unwrap_or(Value::Null);
        if !is_credential_ciphertext(&ciphertext) {
            return Ok(Err(Refusal::needs("The grant's credential is not in the vault", "Store the issued credential in the vault")));
        }
        let vault_id = row.try_get::<Option<String>, _>("vault_id")?.unwrap_or_default();
        if let Some(error) = runtime_vault_access(self.db, &target.runtime_id, &vault_id).await? {
            return Ok(Err(Refusal::needs(error, "Approve this computer for the vault")));
        }
        sqlx::query("update access_grants set last_used_at = now() where id = $1").bind(&grant.id).execute(self.db).await?;
        let env_var = target.details.env_var.clone().unwrap_or_else(|| INVESTIGATION_CREDENTIAL_ENV.into());
        Ok(Ok(ExecOptions {
            credentials: vec![json!({ "envVar": env_var, "ciphertext": ciphertext })],
            env: (!write).then(|| json!({ "PGOPTIONS": READ_ONLY_POSTGRES })),
        }))
    }

    /// `investigate run`: a command on the target's computer.
    async fn run(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let target = match self.resolve_target(run, body).await? {
            Ok(target) => target,
            Err(error) => return refuse(error),
        };
        if target.kind() == "control_plane" {
            return refuse(control_plane_reads_only());
        }
        let command = text(body.get("command"), 8000);
        if command.is_empty() {
            return refuse("Give the command to run after --.");
        }
        match self.gate(run, &target, InvestigationOp::Run, &command, &text(body.get("approvalId"), 80), true).await? {
            Gate::Stop(answer) => Ok(answer),
            Gate::Go { mode, decision, write } => self.execute(run, &target, "run", &command, &command, mode, decision, write).await,
        }
    }

    /// `investigate read`: a file's tail, a folder's listing or a local URL.
    async fn read(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let target = match self.resolve_target(run, body).await? {
            Ok(target) => target,
            Err(error) => return refuse(error),
        };
        let subject = text(body.get("path"), 2000);
        if target.kind() == "control_plane" {
            return self.control_plane_read(run, &target, &subject).await;
        }
        if subject.is_empty() {
            return refuse("Give the path or URL to read.");
        }
        let lines = clamp_number(body.get("lines"), READ_DEFAULT_LINES, 1.0, 5000.0) as i64;
        match self.gate(run, &target, InvestigationOp::Read, &subject, &text(body.get("approvalId"), 80), false).await? {
            Gate::Stop(answer) => Ok(answer),
            Gate::Go { mode, decision, write } => self.execute(run, &target, "read", &subject, &read_command(&subject, lines), mode, decision, write).await,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(&self, run: &AgentRun, target: &Target, op: &str, subject: &str, command: &str, mode: InvestigationMode, decision: InvestigationBehavior, write: bool) -> Result<ToolAnswer> {
        let options = match self.exec_options(target, write).await? {
            Ok(options) => options,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let cwd = target.details.cwd();
        let answer = self
            .hub
            .investigate_exec(InvestigateRequest {
                runtime_id: &target.runtime_id,
                command,
                cwd: cwd.as_deref(),
                timeout_ms: RUN_TIMEOUT_MS,
                stream: false,
                env: options.env,
                credentials: options.credentials,
                request_id: None,
                progress: None,
            })
            .await;
        let output = capped(answer.output.as_deref().unwrap_or_default());
        let recorded = if output.is_empty() { answer.detail.clone() } else { output.clone() };
        record(self.db, self.hub, &RunIds::of(run), target, op, subject, mode, decision, Outcome { ok: answer.ok, output: recorded, exit_code: answer.exit_code.clone() }).await?;
        let mut fields = json!({ "decision": "allow", "ran": answer.ok });
        if let Some(code) = answer.exit_code {
            fields["exitCode"] = code;
        }
        fields["output"] = json!(output);
        fields["detail"] = json!(answer.detail);
        ok(fields)
    }

    /// `investigate watch`: stream a log or a command while the user reproduces the issue.
    async fn watch(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let target = match self.resolve_target(run, body).await? {
            Ok(target) => target,
            Err(error) => return refuse(error),
        };
        if target.kind() == "control_plane" {
            return refuse(control_plane_reads_only());
        }
        let path = text(body.get("path"), 2000);
        let given = text(body.get("command"), 8000);
        if path.is_empty() && given.is_empty() {
            return refuse("Watch a log with --log <path>, or a command after --.");
        }
        // Watching a log is a read of it; a command is checked as one.
        let op = if path.is_empty() { InvestigationOp::Run } else { InvestigationOp::Read };
        let op_name = if path.is_empty() { "run" } else { "read" };
        let subject = if path.is_empty() { given.clone() } else { path.clone() };
        let (mode, decision, write) = match self.gate(run, &target, op, &subject, &text(body.get("approvalId"), 80), path.is_empty()).await? {
            Gate::Stop(answer) => return Ok(answer),
            Gate::Go { mode, decision, write } => (mode, decision, write),
        };
        let options = match self.exec_options(&target, write).await? {
            Ok(options) => options,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let unavailable = if options.credentials.is_empty() { self.hub.investigate_unavailable(&target.runtime_id) } else { self.hub.investigate_live_unavailable(&target.runtime_id) };
        if let Some(error) = unavailable {
            return refuse(error);
        }
        let seconds = clamp_number(body.get("seconds"), WATCH_DEFAULT_SECONDS, 5.0, WATCH_MAX_SECONDS);
        let label = text(body.get("label"), 120);
        let stream = if !label.is_empty() {
            label
        } else if !path.is_empty() {
            format!("{} log", target.name())
        } else {
            js::truncate(&given, 80)
        };
        let watch = Watch {
            id: new_id("iwt"),
            request_id: new_id("req"),
            run: RunIds::of(run),
            target_id: target.id(),
            target: target.name(),
            runtime_id: target.runtime_id.clone(),
            computer: target.computer.clone(),
            stream: stream.clone(),
            started_at: js::now_iso(),
            lines: Vec::new(),
            base: 0,
            stopped: false,
            reason: String::new(),
            stop_requested: None,
        };
        let (watch_id, request_id) = (watch.id.clone(), watch.request_id.clone());
        let shared = Arc::new(Mutex::new(watch));
        self.hub.investigations.add(shared.clone());
        let started = json!({ "runId": run.run_id, "watchId": watch_id, "targetId": target.id(), "target": target.name(), "computer": target.computer, "stream": stream });
        append(self.db, &run.workstream_id, "investigate.watch.started", started, "system").await?;

        let (progress, mut lines) = tokio::sync::mpsc::unbounded_channel::<String>();
        let collector = {
            let shared = shared.clone();
            tokio::spawn(async move {
                while let Some(line) = lines.recv().await {
                    let mut watch = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    watch.lines.push(redact(&line));
                    if watch.lines.len() > WATCH_LINES {
                        let drop = watch.lines.len() - WATCH_LINES;
                        watch.lines.drain(..drop);
                        watch.base += drop;
                    }
                }
            })
        };
        let (db, hub) = (self.db.clone(), self.hub.clone());
        let command = if path.is_empty() { given } else { watch_log_command(&path) };
        let finished = Finished { target: target.clone(), subject, mode, decision, op: format!("watch {op_name}") };
        tokio::spawn(async move {
            let cwd = target.details.cwd();
            let answer = hub
                .investigate_exec(InvestigateRequest {
                    runtime_id: &target.runtime_id,
                    command: &command,
                    cwd: cwd.as_deref(),
                    timeout_ms: (seconds * 1000.0) as u64,
                    stream: true,
                    env: options.env,
                    credentials: options.credentials,
                    request_id: Some(request_id),
                    progress: Some(progress),
                })
                .await;
            let _ = collector.await;
            if let Err(err) = finish_watch(&db, &hub, &shared, &finished, &answer.detail, answer.ok).await {
                eprintln!("[server] could not finish an investigation watch: {err:#}");
            }
        });
        let minutes = (seconds / 60.0).round().max(1.0);
        ok(json!({
            "decision": "allow",
            "watchId": watch_id,
            "message": format!("Watching {stream} on {} for up to {minutes} min. Ask the user to reproduce it now; read lines with `autopilot investigate output {watch_id}` and end it with `autopilot investigate stop {watch_id}`.", target.computer),
        }))
    }

    /// `investigate read --target "Autopilot control plane" <view>`: answered
    /// from the control plane's own records, scoped to the run's project. Read only.
    async fn control_plane_read(&self, run: &AgentRun, target: &Target, subject: &str) -> Result<ToolAnswer> {
        let view = subject.to_lowercase();
        if !CONTROL_PLANE_VIEWS.contains(&view.as_str()) {
            return refuse(format!("Read one of {} from the control plane.", CONTROL_PLANE_VIEWS.join(", ")));
        }
        let (items, lines) = match view.as_str() {
            "runtimes" => self.control_plane_runtimes().await?,
            "checkouts" => control_plane_checkouts(self.db, &run.project_id).await?,
            _ => control_plane_tool_errors(self.db, &run.project_id).await?,
        };
        let output = capped(&lines.join("\n"));
        let (_, configuration) = project(self.db, &run.project_id).await?;
        let mode = project_investigation_mode(&configuration);
        record(self.db, self.hub, &RunIds::of(run), target, "read", &view, mode, InvestigationBehavior::Allow, Outcome { ok: true, output: output.clone(), exit_code: None }).await?;
        let key = if view == "tool-errors" { "toolErrors" } else { view.as_str() };
        let mut fields = json!({ "decision": "allow", "view": view, "output": output });
        fields[key] = Value::Array(items);
        ok(fields)
    }

    /// Every registered computer: online or not, what it can run and the worker it runs.
    async fn control_plane_runtimes(&self) -> Result<(Vec<Value>, Vec<String>)> {
        let online = self.hub.online_runtime_ids();
        let rows = rows(
            self.db,
            "select id, name, host, os, arch, status, last_seen, capabilities, approval_state, machine_id, max_concurrent from runtimes where removed_at is null order by name asc",
            &[],
        )
        .await?;
        let mut items = Vec::new();
        let mut lines = Vec::new();
        for row in &rows {
            let id = field(row, "id");
            let caps = offered_capabilities(row.get("capabilities").unwrap_or(&Value::Null));
            let harnesses: Vec<Value> = caps
                .get("harnesses")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|harness| {
                    json!({
                        "id": js::to_string(harness.get("id").filter(|id| !id.is_null())).unwrap_or_default(),
                        "installed": harness.get("installed") == Some(&Value::Bool(true)),
                        "status": harness.get("status").cloned().unwrap_or(Value::Null),
                        "version": harness.get("version").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect();
            let name = if row.get("name").is_some_and(|name| !name.is_null()) { field(row, "name") } else { id.clone() };
            let is_online = online.contains(&id);
            let last_seen = row.get("last_seen").and_then(Value::as_str).map(str::to_string);
            let approval = field(row, "approval_state");
            let commit = caps.get("commit").and_then(Value::as_str).map(str::to_string);
            let protocol = caps.get("protocol").filter(|protocol| protocol.is_number()).cloned().unwrap_or(json!(1));
            let update_note = caps.get("updateNote").and_then(Value::as_str).map(str::to_string);
            let workspaces = caps.get("workspaces").filter(|list| list.is_array()).cloned().unwrap_or(json!(["shared"]));
            let investigates = caps.get("investigate") == Some(&Value::Bool(true));
            let live = caps.get("investigateLive") == Some(&Value::Bool(true));
            let max_concurrent = row.get("max_concurrent").filter(|value| !value.is_null()).cloned().or_else(|| caps.get("maxConcurrent").filter(|value| !value.is_null()).cloned()).unwrap_or(Value::Null);
            let os_arch = [row.get("os"), row.get("arch")].iter().filter_map(|value| value.and_then(Value::as_str)).filter(|value| !value.is_empty()).collect::<Vec<_>>().join("/");
            let harness_line = if harnesses.is_empty() {
                "no harnesses reported".to_string()
            } else {
                let each = harnesses
                    .iter()
                    .map(|harness| {
                        let id = harness["id"].as_str().unwrap_or_default();
                        let version = js::to_string(Some(&harness["version"])).filter(|_| js::truthy(Some(&harness["version"]))).map(|version| format!(" {version}"));
                        if harness["installed"] == true { format!("{id}{}", version.unwrap_or_default()) } else { format!("{id} (not installed)") }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("harnesses {each}")
            };
            let workspace_line = format!("workspaces {}", workspaces.as_array().into_iter().flatten().map(|item| js::to_string(Some(item)).unwrap_or_default()).collect::<Vec<_>>().join(", "));
            lines.push(line(&[
                Some(format!("{name} ({id})")),
                Some(if is_online { "online".into() } else { format!("offline{}", last_seen.as_ref().map(|at| format!(", last seen {at}")).unwrap_or_default()) }),
                (approval != "approved").then(|| format!("approval {approval}")),
                Some(os_arch),
                Some(format!("worker {}, protocol {}", commit.as_ref().map_or("commit unknown".to_string(), |commit| js::slice(commit, 0, 12)), js::to_string(Some(&protocol)).unwrap_or_default())),
                update_note.as_ref().map(|note| format!("update: {note}")),
                Some(harness_line),
                Some(workspace_line),
                Some(if investigates { if live { "investigates, incl. live systems" } else { "investigates" } } else { "cannot investigate" }.into()),
            ]));
            items.push(json!({
                "runtimeId": id,
                "name": name,
                "host": row.get("host").cloned().unwrap_or(Value::Null),
                "os": row.get("os").cloned().unwrap_or(Value::Null),
                "arch": row.get("arch").cloned().unwrap_or(Value::Null),
                "machineId": row.get("machine_id").cloned().unwrap_or(Value::Null),
                "approval": approval,
                "online": is_online,
                "lastSeen": last_seen,
                "worker": { "commit": commit, "protocol": protocol, "updateNote": update_note },
                "capabilities": {
                    "adapters": caps.get("adapters").filter(|list| list.is_array()).cloned().unwrap_or(json!([])),
                    "harnesses": harnesses,
                    "workspaces": workspaces,
                    "investigate": investigates,
                    "investigateLive": live,
                    "checkoutOnDemand": caps.get("checkoutOnDemand") == Some(&Value::Bool(true)),
                    "maxConcurrent": max_concurrent,
                },
            }));
        }
        if lines.is_empty() {
            lines.push("No computers are registered.".into());
        }
        Ok((items, lines))
    }

    /// `investigate output`: the lines a watch has seen since `since`.
    fn output(&self, run: &AgentRun, body: &Map<String, Value>) -> ToolAnswer {
        let Some(shared) = self.hub.investigations.get(&text(body.get("watchId"), 80)) else { return Err(Refusal::new("Unknown watch")) };
        let watch = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if watch.run.workstream_id != run.workstream_id {
            return Err(Refusal::new("Unknown watch"));
        }
        let since = js::to_number(body.get("since")).floor();
        let since = if since.is_nan() || since <= 0.0 { 0 } else { since as usize }.max(watch.base);
        let lines: Vec<&String> = watch.lines.iter().skip(since - watch.base).collect();
        Ok(json!({
            "lines": lines,
            "next": watch.base + watch.lines.len(),
            "state": if watch.stopped { "stopped" } else { "watching" },
            "reason": watch.reason,
        }))
    }

    /// Stop a watch: the agent's `investigate stop`, or the user's Stop on the watching bar.
    pub async fn stop_watch(&self, watch_id: &str, by_user: bool, workstream_id: Option<&str>) -> Result<ToolAnswer> {
        let Some(shared) = self.hub.investigations.get(watch_id) else { return refuse("Unknown watch") };
        let (runtime_id, request_id, message) = {
            let mut watch = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if workstream_id.is_some_and(|id| watch.run.workstream_id != id) {
                return refuse("Unknown watch");
            }
            if watch.stopped {
                return ok(json!({ "state": "stopped", "message": "Already stopped." }));
            }
            let message = if by_user { "Stopped by the user" } else { "Stopped by the agent" };
            watch.stop_requested = Some(message.into());
            (watch.runtime_id.clone(), watch.request_id.clone(), message)
        };
        if !self.hub.stop_investigation(&runtime_id, &request_id) {
            // The computer is gone: nothing will answer, so the watch ends here.
            let (workstream_id, payload) = {
                let mut watch = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                watch.stopped = true;
                watch.reason = message.into();
                (watch.run.workstream_id.clone(), stopped_payload(&watch))
            };
            append(self.db, &workstream_id, "investigate.watch.stopped", payload, "system").await?;
        }
        ok(json!({ "state": "stopped", "message": message }))
    }

    /// The watches running on a workstream now, for the watching bar. A watch whose run ended is stopped.
    pub async fn active_watches(&self, workstream_id: &str) -> Result<Vec<Value>> {
        let mut watching: Vec<(String, String, Value)> = Vec::new();
        for shared in self.hub.investigations.all() {
            let (id, run_id, view) = {
                let watch = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if watch.run.workstream_id != workstream_id || watch.stopped {
                    continue;
                }
                let view = json!({
                    "id": watch.id, "runId": watch.run.run_id, "targetId": watch.target_id, "target": watch.target,
                    "computer": watch.computer, "stream": watch.stream, "startedAt": watch.started_at,
                });
                (watch.id.clone(), watch.run.run_id.clone(), view)
            };
            watching.push((id, run_id, view));
        }
        let mut out = Vec::new();
        for (id, run_id, view) in watching {
            let status: Option<Option<String>> = sqlx::query_scalar("select status from runs where id = $1").bind(&run_id).fetch_optional(self.db).await?;
            if let Some(status) = status {
                if !matches!(status.as_deref(), Some("leased" | "running")) {
                    let _ = self.stop_watch(&id, false, None).await?;
                    continue;
                }
            }
            out.push(view);
        }
        Ok(out)
    }

    /// `autopilot investigate note`: a repeat report's investigation run writes
    /// why the earlier fixes didn't hold on the ticket.
    async fn note(&self, run: &AgentRun, body: &Map<String, Value>) -> Result<ToolAnswer> {
        let task_id = run.ws.get("project_task_id").and_then(Value::as_str);
        let recorded = match repeat_report::record_investigation_note(self.db, task_id, &run.workstream_id, &run.run_id, body).await? {
            Ok(recorded) => recorded,
            Err(error) => return refuse(error),
        };
        let mut tx = self.db.begin().await?;
        append_workstream(&mut tx, &run.workstream_id, &[("run.progress", json!({ "runId": run.run_id, "message": recorded.message }))], "worker").await?;
        stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
        tx.commit().await?;
        ok(json!({ "status": recorded.status, "message": recorded.next }))
    }
}

enum Gate {
    Go { mode: InvestigationMode, decision: InvestigationBehavior, write: bool },
    Stop(ToolAnswer),
}

#[derive(Default)]
struct ExecOptions {
    credentials: Vec<Value>,
    env: Option<Value>,
}

struct Outcome {
    ok: bool,
    output: String,
    exit_code: Option<Value>,
}

/// What a finished watch records.
struct Finished {
    target: Target,
    subject: String,
    mode: InvestigationMode,
    decision: InvestigationBehavior,
    op: String,
}

/// Whether an approval's scope names exactly this call.
fn binds(scope: &Map<String, Value>, target_id: &str, op: &str, subject: &str) -> bool {
    let scope_op = scope.get("op").filter(|op| !op.is_null()).map_or("run".to_string(), |op| js::to_string(Some(op)).unwrap_or_default());
    scope.get("targetId").and_then(Value::as_str) == Some(target_id) && scope.get("command").and_then(Value::as_str) == Some(subject) && scope_op == op
}

/// Keep a call on the run, and when the target was last used and for what.
#[allow(clippy::too_many_arguments)]
async fn record(db: &PgPool, hub: &WorkerHub, run: &RunIds, target: &Target, op: &str, subject: &str, mode: InvestigationMode, decision: InvestigationBehavior, outcome: Outcome) -> Result<()> {
    let mut tx = db.begin().await?;
    if mode == InvestigationMode::Bypass && hub.investigations.note_bypass(&run.run_id) {
        let message = "Investigation on this project runs in bypass mode: commands run without asking unless a deny rule blocks them.";
        append_workstream(&mut tx, &run.workstream_id, &[("run.progress", json!({ "runId": run.run_id, "message": message }))], "system").await?;
    }
    let read = op.ends_with("read");
    let logins = if read { Vec::new() } else { investigation_logins_of(subject) };
    let mut args = json!({ "op": op, "target": target.name(), "computer": target.computer });
    args[if read { "path" } else { "command" }] = json!(subject);
    args["decision"] = json!(decision.as_str());
    args["mode"] = json!(mode.as_str());
    if !logins.is_empty() {
        args["logins"] = json!(logins);
    }
    if let Some(environment) = &target.details.environment {
        args["grant"] = json!(environment);
    }
    let mut payload = json!({
        "runId": run.run_id, "name": "investigate", "args": args, "ok": outcome.ok, "output": capped(&outcome.output),
        "callId": new_id("call"), "phase": "completed",
    });
    if let Some(code) = outcome.exit_code.filter(Value::is_number) {
        payload["exitCode"] = code;
    }
    append_workstream(&mut tx, &run.workstream_id, &[("tool.call", payload)], "system").await?;
    tx.commit().await?;
    if decision != InvestigationBehavior::Deny {
        let used_for = js::truncate(&format!("{op}: {subject}"), 300);
        sqlx::query("update investigation_targets set last_used_at = now(), last_used_for = $2 where id = $1").bind(target.id()).bind(&used_for).execute(db).await?;
        // Each login the command ran under shows when it was last used, and for what.
        let keys: Vec<String> = logins.iter().map(|login| investigation_name_key(&investigation_login_target_name(login))).collect();
        if !keys.is_empty() && target.kind() != "system" {
            sqlx::query(
                "update investigation_targets set last_used_at = now(), last_used_for = $4
                  where project_id = $1 and kind = 'login' and state = 'approved' and name_key = any($2) and (reach = 'project' or runtime_id = $3)",
            )
            .bind(&run.project_id)
            .bind(&keys)
            .bind(&target.runtime_id)
            .bind(&used_for)
            .execute(db)
            .await?;
        }
    }
    Ok(())
}

fn stopped_payload(watch: &Watch) -> Value {
    json!({ "runId": watch.run.run_id, "watchId": watch.id, "stream": watch.stream, "reason": watch.reason })
}

async fn finish_watch(db: &PgPool, hub: &WorkerHub, shared: &Mutex<Watch>, finished: &Finished, detail: &str, ok: bool) -> Result<()> {
    let (run, payload, output) = {
        let mut watch = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if watch.stopped {
            return Ok(());
        }
        watch.stopped = true;
        watch.reason = watch.stop_requested.clone().unwrap_or_else(|| if ok { "The command ended".into() } else if detail.is_empty() { "Ended".into() } else { detail.into() });
        let payload = stopped_payload(&watch);
        let output = if watch.lines.is_empty() { detail.to_string() } else { watch.lines.join("\n") };
        (watch.run.clone(), payload, output)
    };
    append(db, &run.workstream_id, "investigate.watch.stopped", payload, "system").await?;
    record(db, hub, &run, &finished.target, &finished.op, &finished.subject, finished.mode, finished.decision, Outcome { ok, output, exit_code: None }).await
}

/// Where each of the project's repositories is checked out, and which have no recorded checkout.
async fn control_plane_checkouts(db: &PgPool, project_id: &str) -> Result<(Vec<Value>, Vec<String>)> {
    let repos = rows(db, "select id, name, remote_url, source_path, default_branch from repos where project_id = $1 order by sort_order asc, name asc", &[project_id]).await?;
    let repo_ids: Vec<String> = repos.iter().map(|repo| field(repo, "id")).collect();
    let sources = if repo_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query(
            "select s.repo_id, s.machine_id, s.path, s.updated_at, r.id as runtime_id, r.name as runtime_name
               from repo_local_sources s left join runtimes r on r.machine_id = s.machine_id and r.removed_at is null
              where s.repo_id = any($1) order by s.updated_at desc",
        )
        .bind(&repo_ids)
        .fetch_all(db)
        .await?
        .iter()
        .map(node_row)
        .collect::<Vec<_>>()
    };
    let mut items = Vec::new();
    let mut lines = Vec::new();
    for repo in &repos {
        let id = field(repo, "id");
        let checkouts: Vec<Value> = sources
            .iter()
            .filter(|source| field(source, "repo_id") == id)
            .map(|source| {
                json!({
                    "machineId": field(source, "machine_id"),
                    "runtimeId": source.get("runtime_id").filter(|id| js::truthy(Some(id))).map(|_| field(source, "runtime_id")),
                    "computer": source.get("runtime_name").filter(|name| js::truthy(Some(name))).map(|_| field(source, "runtime_name")),
                    "path": field(source, "path"),
                    "updatedAt": source.get("updated_at").cloned().unwrap_or(Value::Null),
                })
            })
            .collect();
        let remote = repo.get("remote_url").and_then(Value::as_str).map(str::to_string);
        let source_path = repo.get("source_path").and_then(Value::as_str).map(str::to_string);
        let name = field(repo, "name");
        lines.push(line(&[Some(format!("{name} ({id})")), remote.clone(), source_path.as_ref().filter(|path| !path.is_empty()).map(|path| format!("source {path}"))]));
        if checkouts.is_empty() {
            lines.push("  No checkout is recorded on any computer.".into());
        }
        for checkout in &checkouts {
            let computer = checkout["computer"].as_str().map_or_else(|| format!("machine {}", checkout["machineId"].as_str().unwrap_or_default()), str::to_string);
            let recorded = checkout["updatedAt"].as_str().map(|at| format!("recorded {at}"));
            lines.push(format!("  {}", line(&[Some(computer), checkout["path"].as_str().map(str::to_string), recorded])));
        }
        items.push(json!({
            "repoId": id,
            "name": name,
            "remote": repo.get("remote_url").cloned().unwrap_or(Value::Null),
            "defaultBranch": repo.get("default_branch").filter(|branch| !branch.is_null()).map_or("main".to_string(), |_| field(repo, "default_branch")),
            "sourcePath": repo.get("source_path").cloned().unwrap_or(Value::Null),
            "checkouts": checkouts,
        }));
    }
    if lines.is_empty() {
        lines.push("This project has no repositories.".into());
    }
    Ok((items, lines))
}

/// The project's most recent failed tool calls, from every surface: runs, the PM, design and canvas chats.
async fn control_plane_tool_errors(db: &PgPool, project_id: &str) -> Result<(Vec<Value>, Vec<String>)> {
    let found = sqlx::query(
        "select e.seq, e.created_at, e.workstream_id, e.run_id, e.chat_surface, e.chat_id, e.payload, w.title as workstream_title
           from events e
           left join workstreams w on w.id = e.workstream_id
          where e.type = 'tool.call' and e.payload->>'ok' = 'false'
            and (w.project_id = $1
                 or (e.chat_surface = 'planning' and e.chat_id in (select id from planning_conversations where project_id = $1))
                 or (e.chat_surface = 'design' and e.chat_id in (select id from design_reviews where project_id = $1)))
          order by e.seq desc limit $2",
    )
    .bind(project_id)
    .bind(TOOL_ERRORS_LIMIT)
    .fetch_all(db)
    .await?;
    let mut items = Vec::new();
    let mut lines = Vec::new();
    for row in found.iter().map(node_row) {
        let payload = stored_object(row.get("payload").cloned());
        let error = match (payload.get("error").and_then(Value::as_str), payload.get("output").and_then(Value::as_str)) {
            (Some(error), _) if !error.is_empty() => error.to_string(),
            (_, Some(output)) => output.to_string(),
            _ => String::new(),
        };
        let args = payload.get("args").filter(|args| !args.is_null()).or_else(|| payload.get("input").filter(|input| !input.is_null())).cloned().unwrap_or(json!({}));
        let args = cap_investigation_output(&redact(&js::stringify(&args)), 600);
        let error = cap_investigation_output(&redact(&error), 2000);
        let at = row.get("created_at").and_then(Value::as_str).map(str::to_string);
        let workstream_id = row.get("workstream_id").filter(|id| js::truthy(Some(id))).cloned();
        let surface = if workstream_id.is_some() { "workstream".to_string() } else { field(&row, "chat_surface") };
        let workstream = row.get("workstream_title").and_then(Value::as_str).map(str::to_string);
        let chat_id = row.get("chat_id").and_then(Value::as_str).map(str::to_string);
        let run_id = row.get("run_id").filter(|id| !id.is_null()).or_else(|| payload.get("runId").filter(|id| !id.is_null())).cloned().unwrap_or(Value::Null);
        let tool = js::to_string(payload.get("name").filter(|name| !name.is_null()).or_else(|| payload.get("tool").filter(|tool| !tool.is_null()))).unwrap_or_else(|| "tool".into());
        static SPACE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\s+").expect("static pattern"));
        lines.push(line(&[
            at.clone(),
            Some(surface.clone()),
            workstream.clone().or_else(|| chat_id.clone()),
            Some(tool.clone()),
            (args != "{}").then(|| args.clone()),
            Some(js::truncate(&SPACE.replace_all(&error, " "), 400)),
        ]));
        items.push(json!({
            "at": at, "surface": surface, "workstreamId": workstream_id, "workstream": workstream, "chatId": chat_id,
            "runId": run_id, "tool": tool, "args": args, "error": error,
        }));
    }
    if lines.is_empty() {
        lines.push("No failed tool calls are recorded in this project.".into());
    }
    Ok((items, lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_keys_and_shell_paths_are_the_typescript_ones() {
        assert_eq!(investigation_name_key("  MyApp (dev build)! "), "myapp-dev-build");
        assert_eq!(investigation_name_key("gcloud login"), "gcloud-login");
        assert_eq!(shell_path("~"), "~");
        assert_eq!(shell_path("~/Library/Logs/it's.log"), "~/'Library/Logs/it'\\''s.log'");
        assert_eq!(read_command("http://localhost:3000/health", 400), "curl -sS -i --max-time 20 -- 'http://localhost:3000/health'");
        assert_eq!(read_command("/var/log/app.log", 50), "if [ -d '/var/log/app.log' ]; then ls -la '/var/log/app.log'; else tail -n 50 '/var/log/app.log'; fi");
        assert_eq!(watch_log_command(" /tmp/a.log "), "tail -n 0 -F '/tmp/a.log'");
    }

    #[test]
    fn numbers_clamp_as_the_typescript_tool_read_them() {
        assert_eq!(clamp_number(None, 400.0, 1.0, 5000.0), 400.0);
        assert_eq!(clamp_number(Some(&json!("12.9")), 400.0, 1.0, 5000.0), 12.0);
        assert_eq!(clamp_number(Some(&json!(0)), 400.0, 1.0, 5000.0), 400.0);
        assert_eq!(clamp_number(Some(&json!(-3)), 400.0, 1.0, 5000.0), 1.0);
        assert_eq!(clamp_number(Some(&json!(99999)), 600.0, 5.0, 3600.0), 3600.0);
    }
}
