//! The formal verification plugin (`autopilot.formal-verification`): never emits an event and handlers catch their own failures, so the node cannot hold up a ticket or a merge.

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::native::{param, plugin_log, project_node, NativeBinding, NativePlugin, NativeStorage, NativeTool, WorkflowCall};
use super::formal_stategraph::{self, StategraphRun};
use super::node_kit::{self, digest_id, refused, text, NodeTurn, PendingTurns, UserQuestion, NOT_ASKED};
use crate::domain::formal_models::{
    already_modelled, assess, candidate_rank, parse_output, parse_registry, protocol_screen, touched, upkeep_summary, CandidateFinding, FormalOutput, ModelVerdict, Registry, DISMISSALS,
    FORMAL_PLUGIN_ID, REGISTRY_PATH,
};
use crate::domain::hosted_commands::Reach;
use crate::domain::workstream_transcript::{clip_middle, workstream_transcript, TRANSCRIPT_CHARS};
use crate::plugin_host::ToolCaller;

pub const AFTER_RUN_AGENT: &str = "autopilot.formal-verification/after-run";
pub const SCANNER_AGENT: &str = "autopilot.formal-verification/scanner";
pub const STATEGRAPH_AGENT: &str = "autopilot.formal-verification/stategraph";
const CHANGE_EVENTS: [&str; 2] = ["pr.opened", "pr.updated"];
/// A workflow link or the Project Lead sends it.
const SCAN_EVENT: &str = "formal.scan_requested";
const STATEGRAPH_EVENT: &str = "formal.stategraph_requested";

const CHECKS: &str = "checks";
const CANDIDATES: &str = "candidates";
const REGISTRIES: &str = "registries";
const STATEGRAPHS: &str = "stategraphs";
const CHECK_LIMIT: usize = 50;
const DIFF_CHARS: usize = 16_000;
const PATHS_SHOWN: usize = 300;

const OUTPUT: &str = concat!(
    "Write formal.json and no other file. Its JSON is ",
    r#"{"summary":"one short paragraph on what you checked and concluded","checked":true|false,"changedPaths":["every repo path the change touches"],"registryAtHead":<verification/models.json at the change's head, parsed, or null if absent>,"registryAtBase":<the same at the base branch, or null>,"#,
    r#""models":[{"id":"model id","ran":true|false,"exitCode":0,"durationSeconds":12.5,"results":[{"check":"name","expected":"what it must give","actual":"what it gave","ok":true|false}],"note":"why it did not run, or what stood out","#,
    r#""assumptions":[{"assumption":"a stated assumption","status":"holds|broken|unclear","evidence":"file and line, or why"}],"upkeepMinutes":45,"upkeepHow":"how you estimated it"}],"#,
    r#""candidates":[{"title":"...","paths":["code the model would cover"],"ruleAtRisk":"the rule that could be broken, in one sentence","evidence":["what you saw: a path, a commit, an issue"],"risk":"high|medium|low","cost":"small|medium|large"}],"couldNotInspect":["anything you could not read or run"]}."#,
    " Never change the repository, never commit or push, and never build a model: you only check and report.",
);

const AFTER_RUN_INSTRUCTIONS: [&str; 7] = [
    "You check a project's registered formal models after an engineering run. Your working directory is the run's checkout, on the change's head. The change request, its changed paths and a clipped diff are below.",
    "1. Read verification/models.json at the head and at the base branch (git show origin/<base>:verification/models.json). Each model lists `covers` (code globs), `files` (the model's own files), `check` (a command run from the repository root), `assumptions` and `pin`. If there is no registry, set registryAtHead to null, models to [] and go to step 5. Put the parsed registries in registryAtHead and registryAtBase. List every changed path in changedPaths (git diff --name-only origin/<base>...HEAD).",
    "2. For each model whose covers or files match a changed path, run its check command. `setup` says what it needs; install it into $AUTOPILOT_TOOLCHAIN_HOME when missing and you can, never globally. Report ran, exitCode and durationSeconds. When the check prints lines that start with ok, DRIFT or ERROR followed by the check name, expected result and actual result (verification/leases/check.sh does), give one `results` entry per line, with ok true only for lines that start with ok: a mutation that no longer produces its trace is DRIFT and means the model and the code have parted. If it could not run, ran is false and note says why. Do not run a model the change does not touch.",
    "3. For each such model also read its `assumptions` file and judge each stated assumption against the diff: holds, broken or unclear, with the evidence. Report only what the diff bears on.",
    "4. When the change edited a model's files or moved its pin, set upkeepMinutes to the minutes the author spent keeping the model in step (from the first to the last commit touching the model's files, and the transcript), and say how in upkeepHow. Leave both out otherwise. Do not move a pin or edit a model yourself.",
    "5. Candidates: from the diff and the protocol words listed below, name code that holds a distributed or concurrent rule worth a formal model (leases, locks, epochs and fencing, retries, idempotency keys, state machines, queues, recovery). Corroborate each with evidence: past fixes (git log --grep='fix' on the paths), open issues you can read, and whether a registered model or a test already covers it. Drop what a registered model covers. Give a ranked, deduplicated shortlist of at most 5 (paths, the rule at risk, evidence, risk, rough cost: small is a day or less). Report nothing when nothing earns it: an empty list is the usual answer.",
    OUTPUT,
];

const SCANNER_INSTRUCTIONS: [&str; 4] = [
    "You look for code worth a formal model. No ticket is running: read the repository on your own.",
    "Clone each repository named in the task read-only and shallow (git clone --depth 1) into your working directory. Cover the areas the scope names, or the whole repository when it names none. Look for leases, locks, epochs and fencing, retries, idempotency keys, state machines, queues and recovery. Corroborate each with evidence (past fixes in git history, issues you can read, existing tests and models in verification/models.json) and drop what a registered model covers.",
    "Report a ranked, deduplicated shortlist of at most 10 in candidates, and leave models empty, changedPaths empty and registryAtHead and registryAtBase null. If you cannot clone or read a repository, say so in couldNotInspect.",
    OUTPUT,
];

const PM_INSTRUCTIONS: &str = "Formal models. If the autopilot.formal-verification tools are offered to you, the project registers formal models in verification/models.json and a node checks them after each engineering run. Read the latest checks, drift, candidate shortlist and upkeep with autopilot.formal-verification.list.\nA check only warns: pass, warn (the check failed or a mutation stopped producing its trace) or stale (covered code changed without the model or its pin). It never holds up a ticket or a merge. Dismiss stale drift with autopilot.formal-verification.dismiss only when the user tells you the change does not affect the model, and give their reason.\nBefore delegating a ticket that changes a modelled protocol (new states, messages or fields, fence, adoption or recovery changes), put in the brief that the model is updated and passing first, then the code.\nNever build a candidate on your own. To propose one, call autopilot.formal-verification.ask, put the question to the user in your reply and stop. Only after they answer, call autopilot.formal-verification.act; a yes gives you a ticket brief to propose with planning.action, so the project's autonomy and worker-start rules still apply. Start a codebase scan with autopilot.formal-verification.scan only when the user asks for one.\nStatecharts. When the project has the Formal statechart node, it draws the states and arrows of the code with the upstream statechart command, for the codebase as it is and for a pull request against its base (what it adds, changes or removes, and the rules it breaks). Read them with autopilot.formal-verification.graphs and say a pull request's result in plain English: the broken rule, the shortest bug path, then what changed. Start a drawing with autopilot.formal-verification.stategraph only when the user asks to explore how code behaves or what a branch changes. A rule that breaks only warns; it never holds up a ticket or a merge.";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormalSource {
    pub kind: String,
    #[serde(default)]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormalCheck {
    pub id: String,
    pub project_id: String,
    /// `checked`, `incomplete` (something could not be read) or `failed`.
    pub state: String,
    pub summary: String,
    pub source: FormalSource,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<FormalOutput>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    pub project_id: String,
    #[serde(flatten)]
    pub finding: CandidateFinding,
    /// `proposed`, `approved` or `declined`.
    pub status: String,
    pub source: FormalSource,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<UserQuestion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Dismissal {
    reason: String,
    at: String,
}

fn candidate_id(project_id: &str, finding: &CandidateFinding) -> String {
    let mut paths: Vec<String> = finding.paths.iter().map(|path| path.to_lowercase()).collect();
    paths.sort();
    digest_id("fcand", &format!("{project_id}\n{}\n{}", paths.join(","), finding.rule_at_risk.to_lowercase()))
}

pub fn candidate_brief(candidate: &Candidate) -> Value {
    let finding = &candidate.finding;
    let evidence: Vec<String> = finding.evidence.iter().map(|line| format!("- {line}")).collect();
    let objective = [
        format!("Write a TLA+ model of: {}", finding.rule_at_risk),
        String::new(),
        format!("Covers: {}", finding.paths.join(", ")),
        format!("Evidence:\n{}", evidence.join("\n")),
        format!("Risk: {}. Rough cost: {}.", finding.risk, finding.cost),
        format!("Register it in {REGISTRY_PATH} with its covered paths, check command and pin, follow verification/leases as the pattern, and put at least two past bugs in as mutations the check must catch."),
    ]
    .join("\n");
    json!({ "title": js::truncate(&format!("Model for formal verification: {}", finding.title), 300), "objective": objective })
}

/// Keyed `<project>:<id>`.
pub struct FormalStore<'a>(NativeStorage<'a>);

impl<'a> FormalStore<'a> {
    pub fn new(db: &'a PgPool) -> Self {
        FormalStore(NativeStorage { db, plugin_id: FORMAL_PLUGIN_ID })
    }

    pub fn db(&self) -> &'a PgPool {
        self.0.db
    }

    fn pending(&self) -> PendingTurns<'a> {
        PendingTurns(NativeStorage { db: self.0.db, plugin_id: FORMAL_PLUGIN_ID })
    }

    /// Newest first.
    pub async fn checks(&self, project_id: &str) -> Result<Vec<FormalCheck>> {
        let mut checks: Vec<FormalCheck> = node_kit::project_entries(&self.0, CHECKS, project_id).await?;
        checks.sort_by(|a, b| b.at.cmp(&a.at));
        checks.truncate(CHECK_LIMIT);
        Ok(checks)
    }

    async fn put_check(&self, check: &FormalCheck) -> Result<()> {
        self.0.put(CHECKS, &format!("{}:{}", check.project_id, check.id), serde_json::to_value(check)?).await
    }

    /// Highest risk and cheapest first.
    pub async fn candidates(&self, project_id: &str) -> Result<Vec<Candidate>> {
        let mut candidates: Vec<Candidate> = node_kit::project_entries(&self.0, CANDIDATES, project_id).await?;
        candidates.sort_by(|a, b| candidate_rank(&a.finding).cmp(&candidate_rank(&b.finding)).then_with(|| b.created_at.cmp(&a.created_at)));
        Ok(candidates)
    }

    pub async fn candidate(&self, project_id: &str, id: &str) -> Result<Option<Candidate>> {
        Ok(serde_json::from_value(self.0.get(CANDIDATES, &format!("{project_id}:{id}")).await?).ok())
    }

    pub async fn put_candidate(&self, candidate: &Candidate) -> Result<()> {
        self.0.put(CANDIDATES, &format!("{}:{}", candidate.project_id, candidate.id), serde_json::to_value(candidate)?).await
    }

    /// Lets a project with no models and no protocol-shaped change cost no turn.
    async fn known_registry(&self, project_id: &str) -> Result<Option<Registry>> {
        Ok(serde_json::from_value(self.0.get(REGISTRIES, project_id).await?).ok())
    }

    pub async fn registry(&self, project_id: &str) -> Result<Option<Registry>> {
        self.known_registry(project_id).await
    }

    /// Newest first.
    pub async fn stategraphs(&self, project_id: &str) -> Result<Vec<StategraphRun>> {
        let mut runs: Vec<StategraphRun> = node_kit::project_entries(&self.0, STATEGRAPHS, project_id).await?;
        runs.sort_by(|a, b| b.at.cmp(&a.at));
        runs.truncate(CHECK_LIMIT);
        Ok(runs)
    }

    pub async fn stategraph(&self, project_id: &str, id: &str) -> Result<Option<StategraphRun>> {
        Ok(serde_json::from_value(self.0.get(STATEGRAPHS, &format!("{project_id}:{id}")).await?).ok())
    }

    pub async fn put_stategraph(&self, run: &StategraphRun) -> Result<()> {
        self.0.put(STATEGRAPHS, &format!("{}:{}", run.project_id, run.id), serde_json::to_value(run)?).await
    }

    /// A candidate already on record keeps its status and any question put to the user; one a registered model covers is dropped.
    pub async fn add_candidates(&self, project_id: &str, findings: &[CandidateFinding], registry: Option<&Registry>, source: &FormalSource, now: &str) -> Result<()> {
        for finding in findings.iter().filter(|finding| !registry.is_some_and(|registry| already_modelled(registry, finding))) {
            let id = candidate_id(project_id, finding);
            let candidate = match self.candidate(project_id, &id).await? {
                Some(existing) => Candidate { finding: finding.clone(), updated_at: now.to_string(), ..existing },
                None => Candidate {
                    id,
                    project_id: project_id.to_string(),
                    finding: finding.clone(),
                    status: "proposed".into(),
                    source: source.clone(),
                    created_at: now.to_string(),
                    updated_at: now.to_string(),
                    ticket_id: None,
                    proposal: None,
                },
            };
            self.put_candidate(&candidate).await?;
        }
        Ok(())
    }

    async fn put_registry(&self, project_id: &str, registry: &Registry) -> Result<()> {
        self.0.put(REGISTRIES, project_id, serde_json::to_value(registry)?).await
    }

    /// `(model id, reason)`.
    async fn dismissals(&self, project_id: &str, workstream_id: &str) -> Result<Vec<(String, String)>> {
        let prefix = format!("{project_id}:{workstream_id}:");
        Ok(self.0.list(DISMISSALS).await?.into_iter().filter_map(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), serde_json::from_value::<Dismissal>(value).ok()?.reason))).collect())
    }

    async fn dismiss(&self, project_id: &str, workstream_id: &str, model: &str, dismissal: &Dismissal) -> Result<()> {
        self.0.put(DISMISSALS, &format!("{project_id}:{workstream_id}:{model}"), serde_json::to_value(dismissal)?).await
    }

    pub async fn remember_turn(&self, project_id: &str, source: &FormalSource) -> Result<()> {
        self.pending().remember(project_id, &source.turn_id, source).await
    }

    pub async fn recall_turn(&self, project_id: &str, turn_id: &str) -> Result<Option<FormalSource>> {
        self.pending().recall(project_id, turn_id).await
    }

    pub async fn forget_turn(&self, project_id: &str, turn_id: &str) -> Result<()> {
        self.pending().forget(project_id, turn_id).await
    }
}

async fn queue_formal_turn(db: &PgPool, turn: NodeTurn, node: Option<&ProjectWorkflowNode>, mut source: FormalSource) -> Result<std::result::Result<String, String>> {
    let project_id = turn.project_id.clone();
    let id = match node_kit::queue_node_turn(db, turn, node, "Formal verification").await? {
        Ok(id) => id,
        Err(error) => return Ok(Err(error)),
    };
    source.turn_id = id.clone();
    FormalStore::new(db).remember_turn(&project_id, &source).await?;
    Ok(Ok(id))
}

fn payload_paths(payload: &Value) -> Vec<String> {
    payload.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

/// Skips the check when the project has no model the change touches and the change shows no protocol-shaped code.
pub async fn on_change(reach: &Reach<'_>, project_id: &str, payload: &Value, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<Option<String>, String>> {
    let diff = match text(payload, "remoteUrl") {
        Some(remote) => {
            let (base, head) = (text(payload, "base"), text(payload, "head"));
            let number = payload.get("number").and_then(Value::as_i64);
            Some(crate::domain::diffs::read_change_diff(reach.host, &remote, number, base.as_deref(), head.as_deref()).await)
        }
        None => None,
    };
    queue_change(reach.db, project_id, payload, diff, node).await
}

/// `diff` is none when the change names no remote; `Ok(Ok(None))` means nothing to check.
pub async fn queue_change(
    db: &PgPool,
    project_id: &str,
    payload: &Value,
    diff: Option<std::result::Result<Value, String>>,
    node: Option<&ProjectWorkflowNode>,
) -> Result<std::result::Result<Option<String>, String>> {
    let store = FormalStore::new(db);
    let paths = payload_paths(payload);
    let patch = match &diff {
        Some(Ok(comparison)) => comparison.get("patch").and_then(Value::as_str).unwrap_or_default().to_string(),
        _ => String::new(),
    };
    let screen = protocol_screen(&paths, &patch);
    if let Some(known) = store.known_registry(project_id).await? {
        if touched(&known, &paths).is_empty() && !paths.iter().any(|path| path == REGISTRY_PATH) && screen.is_empty() {
            return Ok(Ok(None));
        }
    }
    let workstream_id = text(payload, "workstreamId");
    let task_id = text(payload, "taskId");
    let title = text(payload, "title").unwrap_or_else(|| "the change".into());
    let number = payload.get("number").and_then(Value::as_i64);
    let url = text(payload, "url");
    let base = text(payload, "base").unwrap_or_else(|| "main".into());
    let transcript = match &workstream_id {
        Some(id) => workstream_transcript(db, id, TRANSCRIPT_CHARS / 2).await?,
        None => String::new(),
    };
    let objective = [
        format!("Change: {title}"),
        number.map(|number| format!("Pull request #{number}")).unwrap_or_default(),
        url.clone().unwrap_or_default(),
        format!("Base branch: {base}"),
        "Check the registered formal models this change concerns and propose candidates for new ones.".into(),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let mut instructions: Vec<String> = AFTER_RUN_INSTRUCTIONS.iter().map(|line| line.to_string()).collect();
    let shown: Vec<&str> = paths.iter().take(PATHS_SHOWN).map(String::as_str).collect();
    instructions.push(format!("Changed paths ({}):\n{}", paths.len(), shown.join("\n")));
    instructions.push(if screen.is_empty() {
        "Protocol words found in the change: none.".to_string()
    } else {
        format!(
            "Protocol words found in the change: {}.",
            screen.iter().map(|(word, path)| format!("{word} ({path})")).collect::<Vec<_>>().join(", ")
        )
    });
    instructions.push(match diff {
        Some(Ok(_)) if !patch.is_empty() => format!("Code changes (diff of the change request):\n{}", clip_middle(&patch, DIFF_CHARS)),
        Some(Err(error)) => format!("The diff could not be read ({error}); read it from the checkout and say so in couldNotInspect if you cannot."),
        _ => "No diff was supplied; read it from the checkout.".to_string(),
    });
    if !transcript.is_empty() {
        instructions.push(format!("Transcript of the agent that wrote the change (for upkeep time):\n{transcript}"));
    }
    let turn = NodeTurn {
        agent: AFTER_RUN_AGENT,
        project_id: project_id.to_string(),
        workstream_id: workstream_id.clone(),
        task_id: task_id.clone(),
        title: js::truncate(&format!("Formal models after {title}"), 200),
        objective,
        instructions,
    };
    let source = FormalSource { kind: "run".into(), turn_id: String::new(), workstream_id, task_id, title: Some(title), number, url };
    Ok(queue_formal_turn(db, turn, node, source).await?.map(Some))
}

/// Never part of the automatic step.
pub async fn start_scan(db: &PgPool, project_id: &str, scope: Option<&str>, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<String, String>> {
    let readable = node_kit::project_remotes(db, project_id).await?;
    if readable.is_empty() {
        return Ok(Err("The project has no repository with a remote to scan.".into()));
    }
    let scope = scope.map(js::trim).unwrap_or_default();
    let mut objective = node_kit::remotes_objective(&readable);
    objective.push(if scope.is_empty() { "Scope: the whole codebase.".into() } else { format!("Scope: {scope}") });
    let turn = NodeTurn {
        agent: SCANNER_AGENT,
        project_id: project_id.to_string(),
        workstream_id: None,
        task_id: None,
        title: "Scan the codebase for formal model candidates".into(),
        objective: objective.join("\n"),
        instructions: SCANNER_INSTRUCTIONS.iter().map(|line| line.to_string()).collect(),
    };
    let title = if scope.is_empty() { "Codebase scan".to_string() } else { format!("Scan: {scope}") };
    let source = FormalSource { kind: "scan".into(), turn_id: String::new(), workstream_id: None, task_id: None, title: Some(title), number: None, url: None };
    queue_formal_turn(db, turn, node, source).await
}

/// A failed or unreadable turn is a failed check and nothing else.
pub async fn record_formal_turn(db: &PgPool, result: &Value, now: &str) -> Result<Option<FormalCheck>> {
    let store = FormalStore::new(db);
    let (project_id, turn_id) = (text(result, "projectId").unwrap_or_default(), text(result, "turnId").unwrap_or_default());
    let Some(source) = store.recall_turn(&project_id, &turn_id).await? else {
        return Ok(None);
    };
    let recorded = record_with(&store, result, &project_id, &turn_id, source, now).await;
    store.forget_turn(&project_id, &turn_id).await.ok();
    Ok(recorded.ok())
}

async fn record_with(store: &FormalStore<'_>, result: &Value, project_id: &str, turn_id: &str, source: FormalSource, now: &str) -> Result<FormalCheck> {
    let check = |state: &str, summary: String, output: Option<FormalOutput>| FormalCheck {
        id: turn_id.to_string(),
        project_id: project_id.to_string(),
        state: state.to_string(),
        summary,
        source: source.clone(),
        at: now.to_string(),
        output,
    };
    let status = result.get("status").and_then(Value::as_str).unwrap_or_default();
    let parsed = if status == "completed" { parse_output(result.get("output")) } else { None };
    let Some(output) = parsed else {
        let why = if status != "completed" { text(result, "error").unwrap_or_else(|| format!("The turn {status}.")) } else { "The agent finished without a readable formal.json.".into() };
        let saved = check("failed", why, None);
        store.put_check(&saved).await?;
        return Ok(saved);
    };
    let registry = output.registry_at_head.as_ref().map(parse_registry).and_then(Result::ok);
    if let Some(registry) = &registry {
        store.put_registry(project_id, registry).await?;
    }
    store.add_candidates(project_id, &output.candidates, registry.as_ref(), &source, now).await?;
    let state = match (output.checked, output.could_not_inspect.is_empty()) {
        (true, true) => "checked",
        (true, false) => "incomplete",
        (false, _) => "failed",
    };
    let saved = check(state, output.summary.clone(), Some(output));
    store.put_check(&saved).await?;
    Ok(saved)
}

/// With the dismissals of its workstream applied.
async fn verdicts(store: &FormalStore<'_>, check: &FormalCheck) -> Result<(Vec<ModelVerdict>, Option<String>)> {
    let Some(output) = &check.output else {
        return Ok((Vec::new(), None));
    };
    let dismissed = match &check.source.workstream_id {
        Some(workstream) => store.dismissals(&check.project_id, workstream).await?,
        None => Vec::new(),
    };
    let assessment = assess(output, &dismissed);
    Ok((assessment.verdicts, assessment.registry_problem))
}

async fn describe_check(store: &FormalStore<'_>, check: &FormalCheck) -> Result<(Value, Vec<ModelVerdict>)> {
    let (verdicts, registry_problem) = verdicts(store, check).await?;
    let worst = verdicts
        .iter()
        .map(|verdict| verdict.status.label())
        .find(|label| *label == "stale")
        .or_else(|| verdicts.iter().map(|verdict| verdict.status.label()).find(|label| *label == "warn"))
        .unwrap_or("pass");
    let stategraph = match (&check.source.workstream_id, check.source.number) {
        (None, None) => Vec::new(),
        (workstream, number) => formal_stategraph::runs(store.db(), &check.project_id, workstream.as_deref(), number).await?,
    };
    let described = json!({
        "stategraph": stategraph.first().map(|run| json!({ "id": run.id, "verdict": run.verdict(), "sentence": formal_stategraph::verdict_sentence(run) })),
        "id": check.id,
        "at": check.at,
        "state": check.state,
        "result": if verdicts.is_empty() { "no model concerned" } else { worst },
        "summary": check.summary,
        "source": check.source,
        "models": verdicts,
        "registryProblem": registry_problem,
        "couldNotInspect": check.output.as_ref().map(|output| output.could_not_inspect.clone()).unwrap_or_default(),
    });
    Ok((described, verdicts))
}

fn describe_candidate(candidate: &Candidate) -> Value {
    let mut out = json!({
        "id": candidate.id,
        "title": candidate.finding.title,
        "paths": candidate.finding.paths,
        "ruleAtRisk": candidate.finding.rule_at_risk,
        "evidence": candidate.finding.evidence,
        "risk": candidate.finding.risk,
        "cost": candidate.finding.cost,
        "status": candidate.status,
        "source": candidate.source,
    });
    if let Some(ticket_id) = &candidate.ticket_id {
        out["ticketId"] = json!(ticket_id);
    }
    if let Some(proposal) = &candidate.proposal {
        out["awaitingYourQuestionAnswer"] = json!(proposal.answered_at.is_none());
        out["proposal"] = json!(proposal);
    }
    out
}

async fn opted_in(db: &PgPool, project_id: &str) -> Result<bool> {
    for agent in [AFTER_RUN_AGENT, SCANNER_AGENT, STATEGRAPH_AGENT] {
        if project_node(db, project_id, agent).await?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Scanning needs the scan node and drawing the stategraph node; the other tools any of the nodes.
pub async fn formal_tool_available(db: &PgPool, tool_id: &str, project_id: &str) -> bool {
    let needs = match tool_id {
        "scan" => Some(SCANNER_AGENT),
        "stategraph" => Some(STATEGRAPH_AGENT),
        _ => None,
    };
    let answer = match needs {
        Some(agent) => project_node(db, project_id, agent).await.map(|node| node.is_some()),
        None => opted_in(db, project_id).await,
    };
    answer.unwrap_or(false)
}

/// Building a candidate refuses until the user answered the recorded question, and then only hands back a ticket brief for `planning.action`.
pub async fn call_formal_tool(db: &PgPool, tool: &str, input: &Value, caller: &ToolCaller, now: &str) -> Result<Value> {
    let store = FormalStore::new(db);
    let project_id = caller.project_id.as_str();
    let arg = |name: &str| input.get(name).and_then(Value::as_str).map(js::trim).filter(|value| !value.is_empty()).map(str::to_string);
    match tool {
        "list" => {
            let status = arg("status");
            let candidates: Vec<Value> =
                store.candidates(project_id).await?.iter().filter(|candidate| status.as_ref().is_none_or(|status| &candidate.status == status)).map(describe_candidate).collect();
            let mut checks = Vec::new();
            let mut all_verdicts: Vec<ModelVerdict> = Vec::new();
            let recorded = store.checks(project_id).await?;
            for (index, check) in recorded.iter().enumerate() {
                let (described, verdicts) = describe_check(&store, check).await?;
                if index < 10 {
                    checks.push(described);
                }
                all_verdicts.extend(verdicts);
            }
            let models = store.known_registry(project_id).await?.map(|registry| {
                registry.models.iter().map(|model| json!({ "id": model.id, "title": model.title, "covers": model.covers, "check": model.check, "pin": model.pin })).collect::<Vec<_>>()
            });
            let stategraphs: Vec<Value> = store.stategraphs(project_id).await?.iter().take(5).map(formal_stategraph::run_summary).collect();
            Ok(json!({ "models": models, "checks": checks, "candidates": candidates, "stategraphs": stategraphs, "upkeep": upkeep_summary(&all_verdicts) }))
        }
        "graphs" => formal_stategraph::graphs_tool(db, project_id, input).await,
        "stategraph" => {
            let Some(node) = project_node(db, project_id, STATEGRAPH_AGENT).await? else {
                return Ok(refused("This project has not added the Formal statechart node to its workflow."));
            };
            let mut request = input.clone();
            if request.get("workstreamId").is_none() {
                request["workstreamId"] = json!(caller.workstream_id);
            }
            Ok(match formal_stategraph::on_request(db, project_id, &request, Some(&node)).await {
                Ok(Ok(turn_id)) => json!({ "ok": true, "turnId": turn_id, "message": "The chart run is queued; read it with autopilot.formal-verification.graphs when it finishes." }),
                Ok(Err(reason)) => refused(&reason),
                Err(error) => refused(&error.to_string()),
            })
        }
        "dismiss" => {
            let (Some(model), Some(reason)) = (arg("model"), arg("reason")) else {
                return Ok(refused("dismiss needs the model id and the user's reason."));
            };
            let check = match arg("checkId") {
                Some(id) => store.checks(project_id).await?.into_iter().find(|check| check.id == id),
                None => {
                    let mut found = None;
                    for check in store.checks(project_id).await? {
                        if verdicts(&store, &check).await?.0.iter().any(|verdict| verdict.id == model && verdict.stale) {
                            found = Some(check);
                            break;
                        }
                    }
                    found
                }
            };
            let Some(workstream_id) = check.and_then(|check| check.source.workstream_id) else {
                return Ok(refused("No check of a workstream flagged that model as stale."));
            };
            store.dismiss(project_id, &workstream_id, &model, &Dismissal { reason, at: now.to_string() }).await?;
            Ok(json!({ "ok": true, "message": "Dismissed for that workstream's change; a later change that touches the model's code is flagged again." }))
        }
        "scan" => {
            let Some(node) = project_node(db, project_id, SCANNER_AGENT).await? else {
                return Ok(refused("This project has not added the Formal model candidate scan node to its workflow."));
            };
            Ok(match start_scan(db, project_id, arg("scope").as_deref(), Some(&node)).await {
                Ok(Ok(turn_id)) => {
                    json!({ "ok": true, "turnId": turn_id, "message": "The scan is queued; its candidates will appear in the shortlist." })
                }
                Ok(Err(reason)) => refused(&reason),
                Err(error) => refused(&error.to_string()),
            })
        }
        "ask" | "act" => {
            let Some(conversation_id) = caller.conversation_id.as_deref() else {
                return Ok(refused(NOT_ASKED));
            };
            let Some(candidate) = (match arg("id") {
                Some(id) => store.candidate(project_id, &id).await?,
                None => None,
            }) else {
                return Ok(refused("That candidate does not exist."));
            };
            if tool == "ask" {
                let proposal = node_kit::ask(db, conversation_id, "build".into(), &arg("question").unwrap_or_default(), None, now).await?;
                store.put_candidate(&Candidate { updated_at: now.to_string(), proposal: Some(proposal), ..candidate }).await?;
                return Ok(json!({ "ok": true, "message": "Recorded. Ask the user now and wait for their answer; do not call act until they have replied." }));
            }
            if let Some(why) = node_kit::unanswered(db, candidate.proposal.as_ref(), conversation_id).await? {
                return Ok(refused(why));
            }
            let Some(proposal) = candidate.proposal.clone() else {
                return Ok(refused("The user has not been asked about this. Call ask first."));
            };
            let done = UserQuestion { answered_at: Some(now.to_string()), ..proposal };
            if !node_kit::said_yes(arg("answer").as_deref()) {
                store.put_candidate(&Candidate { status: "declined".into(), proposal: Some(done), updated_at: now.to_string(), ..candidate }).await?;
                return Ok(json!({ "ok": true, "message": "The user declined. The candidate is closed and nothing is built." }));
            }
            let brief = candidate_brief(&candidate);
            let ticket_id = arg("ticketId").or(candidate.ticket_id.clone());
            store.put_candidate(&Candidate { status: "approved".into(), proposal: Some(done), updated_at: now.to_string(), ticket_id, ..candidate }).await?;
            Ok(json!({
                "ok": true,
                "message": "The user agreed. Propose the ticket with planning.action (create_task, then delegate); the project's autonomy and worker-start rules still apply, and nothing has been started.",
                "brief": brief,
            }))
        }
        other => anyhow::bail!("This plugin has no tool \"{other}\"."),
    }
}

pub struct FormalVerificationPlugin;

impl NativePlugin for FormalVerificationPlugin {
    fn id(&self) -> &'static str {
        FORMAL_PLUGIN_ID
    }

    fn workflow(&self) -> Vec<NativeBinding> {
        let mut bindings: Vec<NativeBinding> = CHANGE_EVENTS.iter().map(|event| NativeBinding { agent: AFTER_RUN_AGENT.to_string(), event }).collect();
        bindings.push(NativeBinding { agent: SCANNER_AGENT.to_string(), event: SCAN_EVENT });
        bindings.extend(CHANGE_EVENTS.iter().map(|event| NativeBinding { agent: STATEGRAPH_AGENT.to_string(), event }));
        bindings.push(NativeBinding { agent: STATEGRAPH_AGENT.to_string(), event: STATEGRAPH_EVENT });
        bindings
    }

    fn workflow_event<'a>(&'a self, reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        async move {
            let node = call.delivery.get("to").and_then(|node| serde_json::from_value::<ProjectWorkflowNode>(node.clone()).ok());
            let failed = |what: &str, reason: String| {
                plugin_log(FORMAL_PLUGIN_ID, &format!("{what} was not started: {reason}"));
                json!({ "queued": false, "reason": reason })
            };
            if call.agent == SCANNER_AGENT {
                let scope = call.payload.get("scope").and_then(Value::as_str);
                return Ok(match start_scan(reach.db, call.project_id, scope, node.as_ref()).await {
                    Ok(Ok(turn_id)) => json!({ "queued": true, "turnId": turn_id }),
                    outcome => failed(
                        "the formal model scan",
                        outcome.map_or_else(|error| error.to_string(), |refusal| refusal.err().unwrap_or_default()),
                    ),
                });
            }
            if call.agent == STATEGRAPH_AGENT {
                let queued = if call.event == STATEGRAPH_EVENT {
                    formal_stategraph::on_request(reach.db, call.project_id, call.payload, node.as_ref()).await
                } else {
                    formal_stategraph::on_change(reach.db, call.project_id, call.payload, node.as_ref()).await
                };
                return Ok(match queued {
                    Ok(Ok(turn_id)) => json!({ "queued": true, "turnId": turn_id }),
                    outcome => failed("the statechart", outcome.map_or_else(|error| error.to_string(), |refusal| refusal.err().unwrap_or_default())),
                });
            }
            Ok(match on_change(reach, call.project_id, call.payload, node.as_ref()).await {
                Ok(Ok(Some(_))) => json!({ "queued": true }),
                Ok(Ok(None)) => json!({ "queued": false, "reason": "no registered model concerns the change" }),
                outcome => failed(
                    "the formal model check",
                    outcome.map_or_else(|error| error.to_string(), |refusal| refusal.err().unwrap_or_default()),
                ),
            })
        }
        .boxed()
    }

    fn turns(&self) -> Vec<String> {
        vec![AFTER_RUN_AGENT.to_string(), SCANNER_AGENT.to_string(), STATEGRAPH_AGENT.to_string()]
    }

    fn turn_result<'a>(&'a self, reach: &'a Reach<'a>, result: &'a Value) -> BoxFuture<'a, Result<Value>> {
        async move {
            if result.get("agent").and_then(Value::as_str) == Some(STATEGRAPH_AGENT) {
                let run = formal_stategraph::record_turn(reach.db, result, &js::now_iso()).await.ok().flatten();
                return Ok(run.map_or(Value::Null, |run| json!({ "id": run.id, "state": run.state, "verdict": run.verdict() })));
            }
            let check = record_formal_turn(reach.db, result, &js::now_iso()).await.ok().flatten();
            Ok(check.map_or(Value::Null, |check| json!({ "id": check.id, "state": check.state })))
        }
        .boxed()
    }

    fn tools(&self) -> Vec<NativeTool> {
        vec![
            NativeTool {
                id: "list",
                name: "Read formal model checks",
                description: "Read the project's registered formal models, the latest after-run checks (pass, warn or stale per model, with drift and broken assumptions), the ranked shortlist of candidates for new models and the upkeep time per model against the one-hour budget.",
                usage: "Call it to see the state of the models. Pass status (proposed, approved, declined) to filter candidates.",
                permission: "formal:read",
                parameters: json!([param("status", "string", "proposed, approved or declined.", false)]),
                roles: &["pm", "breakout"],
                checks_availability: true,
            },
            NativeTool {
                id: "graphs",
                name: "Read statecharts",
                description: "Read the state graphs the project's Formal statechart node drew: for each chart its states, arrows, rules (holds or breaks, with the shortest bug path) and, for a change, what it adds, changes or removes against its base. Pass id for one run in full.",
                usage: "Call it to see how code behaves or what a pull request does to it. Pass workstreamId or number (a pull request number) to narrow the runs; pass id for the full charts of one run.",
                permission: "formal:read",
                parameters: json!([param("id", "string", "One run's id, for its full charts.", false), param("workstreamId", "string", "Only runs of this workstream.", false), param("number", "number", "Only runs of this pull request.", false)]),
                roles: &["engineering", "pm", "breakout"],
                checks_availability: true,
            },
            NativeTool {
                id: "stategraph",
                name: "Draw a statechart",
                description: "Start a Formal statechart run that reads the project's repositories, models how the code moves between states and draws it. With base and head it compares a branch with its base. It reads and reports; it changes nothing.",
                usage: "Call it when the user wants to explore how a codebase behaves or what a branch changes. Optional scope narrows it, repository picks one linked repository, base and head name the branches to compare.",
                permission: "formal:stategraph",
                parameters: json!([param("scope", "string", "An area or path to focus on.", false), param("repository", "string", "One linked repository's name.", false), param("base", "string", "The base branch.", false), param("head", "string", "The branch to compare with its base.", false)]),
                roles: &["pm", "breakout"],
                checks_availability: true,
            },
            NativeTool {
                id: "dismiss",
                name: "Dismiss a stale model flag",
                description: "Record that a change that touched a model's covered code does not affect the model, with the user's reason. The model stops being flagged stale for that workstream's change; a later change flags it again.",
                usage: "Call it only when the user says the change does not affect the model. model is the model id and reason is theirs, in their words. Pass checkId to pick the check; otherwise the newest check that flagged the model is used.",
                permission: "formal:dismiss",
                parameters: json!([param("model", "string", "The model id.", true), param("reason", "string", "Why the change does not affect the model.", true), param("checkId", "string", "The check to dismiss it on.", false)]),
                roles: &["pm"],
                checks_availability: true,
            },
            NativeTool {
                id: "scan",
                name: "Scan the codebase for formal model candidates",
                description: "Start a scanner agent that reads the project's repositories on its own, outside any ticket run, and adds candidates for formal models to the shortlist. Needs the project's Formal model candidate scan node. It reads and reports; it builds nothing.",
                usage: "Call it only when the user asks for a scan. Optional scope narrows it to an area.",
                permission: "formal:scan",
                parameters: json!([param("scope", "string", "An area or path to focus on.", false)]),
                roles: &["pm"],
                checks_availability: true,
            },
            NativeTool {
                id: "ask",
                name: "Ask the user about a model candidate",
                description: "Record that you are asking the user whether to build a formal model for a candidate. Nothing is started or changed by this call.",
                usage: "Call it, then put the question to the user in your reply (the paths, the rule at risk, the evidence and the rough cost) and stop. Only after they answer, call autopilot.formal-verification.act.",
                permission: "formal:ask",
                parameters: json!([param("id", "string", "The candidate's id.", true), param("question", "string", "The question as you put it to the user.", true)]),
                roles: &["pm"],
                checks_availability: true,
            },
            NativeTool {
                id: "act",
                name: "Act on a model candidate the user answered",
                description: "Carry out what the user agreed to: approve the candidate and get the ticket brief to propose with planning.action, or close it when they declined. Refused until the user has answered in the conversation after the question. It starts no worker itself.",
                usage: "Call it after the user answered. answer is yes or no as they said it. For a yes, take the returned brief to planning.action (create_task, then delegate); pass ticketId here once it exists.",
                permission: "formal:act",
                parameters: json!([param("id", "string", "The candidate's id.", true), param("answer", "string", "yes or no, as the user answered.", true), param("ticketId", "string", "The ticket created for building it.", false)]),
                roles: &["pm"],
                checks_availability: true,
            },
        ]
    }

    fn tool_available<'a>(&'a self, reach: &'a Reach<'a>, tool_id: &'a str, project_id: &'a str) -> BoxFuture<'a, bool> {
        formal_tool_available(reach.db, tool_id, project_id).boxed()
    }

    fn call_tool<'a>(&'a self, reach: &'a Reach<'a>, tool_id: &'a str, input: Value, caller: &'a ToolCaller) -> BoxFuture<'a, Result<Value>> {
        async move { call_formal_tool(reach.db, tool_id, &input, caller, &js::now_iso()).await }.boxed()
    }

    fn agents(&self) -> Vec<(String, String)> {
        vec![("pm".to_string(), PM_INSTRUCTIONS.to_string())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::formal_models::AFTER_RUN;

    fn finding(paths: &[&str], rule: &str) -> CandidateFinding {
        CandidateFinding {
            title: "Queue claim".into(),
            paths: paths.iter().map(|path| path.to_string()).collect(),
            rule_at_risk: rule.into(),
            evidence: vec!["fix 1234 reordered the claim".into()],
            risk: "high".into(),
            cost: "small".into(),
        }
    }

    #[test]
    fn a_candidate_id_ignores_case_and_path_order() {
        let a = candidate_id("proj_1", &finding(&["src/B.rs", "src/a.rs"], "One claimer"));
        assert_eq!(a, candidate_id("proj_1", &finding(&["src/a.rs", "src/b.rs"], "one claimer")));
        assert_ne!(a, candidate_id("proj_2", &finding(&["src/a.rs", "src/b.rs"], "one claimer")));
    }

    #[test]
    fn a_brief_names_the_rule_the_evidence_and_the_registration() {
        let candidate = Candidate {
            id: "fcand_1".into(),
            project_id: "proj_1".into(),
            finding: finding(&["src/queue.rs"], "A job is claimed once."),
            status: "approved".into(),
            source: FormalSource { kind: "run".into(), turn_id: String::new(), workstream_id: None, task_id: None, title: None, number: None, url: None },
            created_at: String::new(),
            updated_at: String::new(),
            ticket_id: None,
            proposal: None,
        };
        let brief = candidate_brief(&candidate);
        assert_eq!(brief["title"], "Model for formal verification: Queue claim");
        let objective = brief["objective"].as_str().unwrap();
        assert!(objective.contains("A job is claimed once.") && objective.contains("- fix 1234 reordered the claim") && objective.contains(REGISTRY_PATH));
    }

    #[test]
    fn the_after_run_capability_is_the_one_the_manifest_declares() {
        let manifest: Value = serde_json::from_str(include_str!("../../../../plugins/formal-verification/plugin.json")).unwrap();
        assert_eq!(manifest["id"], FORMAL_PLUGIN_ID);
        let nodes = manifest["contributes"].as_array().unwrap();
        assert_eq!(nodes[0]["capability"], AFTER_RUN);
        assert_eq!(nodes[0]["subscribes"], json!(CHANGE_EVENTS));
        assert_eq!(nodes[1]["subscribes"], json!([SCAN_EVENT]));
        assert_eq!(nodes[2]["id"], "stategraph");
        assert_eq!(nodes[2]["capability"], "formal.stategraph");
        assert_eq!(nodes[2]["subscribes"], json!([CHANGE_EVENTS[0], CHANGE_EVENTS[1], STATEGRAPH_EVENT]));
    }
}
