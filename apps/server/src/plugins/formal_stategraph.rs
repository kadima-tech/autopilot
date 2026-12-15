//! The stategraph node of the formal verification plugin: an agent draws a codebase's states and arrows with the pinned upstream statechart command, and the server reads, diffs and keeps what it drew.

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;
use autopilot_contracts::stategraph::{read_charts, ChartRule, RuleOutcome, StategraphChart, MAX_CHART_TEXT, UPSTREAM_COMMIT, UPSTREAM_REPOSITORY, UPSTREAM_SCRIPT};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;

use super::formal_verification::{FormalSource, FormalStore, STATEGRAPH_AGENT};
use super::node_kit::{self, refused, text, NodeTurn};
use crate::domain::formal_models::{CandidateFinding, REGISTRY_PATH};

const OUTPUT: &str = concat!(
    "Write stategraph.json and no other file in the working directory. Its JSON is ",
    r#"{"summary":"one short paragraph on what you drew and concluded","charted":true|false,"charts":[{"id":"short-slug","repository":"repository name","title":"what the chart shows","kind":"tla+|lean","modelId":"id in verification/models.json, or omit","covers":["code paths it describes"],"#,
    r#""rules":[{"name":"INVARIANT or PROPERTY name","sentence":"the rule in the operator's words"}],"#,
    r#""base":{"ref":"base branch or commit","mermaid":"chart.mmd (lemmas.mmd for Lean) as written","proof":"proof.mmd as written, Lean only","report":"report.md as written","exitCode":0,"seconds":3.2},"#,
    r#""head":{"ref":"head branch or commit","mermaid":"...","report":"...","exitCode":1,"seconds":3.4},"#,
    r#""leftOut":"what the model leaves out of the real system","hidden":"steps the view hides, or empty","command":"the command that draws it again"}],"#,
    r#""couldNotInspect":["anything you could not read, install or run"]}."#,
    " Copy chart.mmd, lemmas.mmd, proof.mmd and report.md byte for byte; never edit a chart by hand. Leave base out when there is no base to compare with, and head out when the chart is of the existing code only.",
);

fn upstream_lines() -> Vec<String> {
    vec![
        format!(
            "Upstream command (MIT, Lauren Tan, cursor/plugins). Fetch it once into a new folder outside every repository, at the pinned commit and no other: git init upstream && cd upstream && git remote add origin {UPSTREAM_REPOSITORY} && git fetch --depth 1 origin {UPSTREAM_COMMIT} && git checkout FETCH_HEAD. Keep its LICENSE file beside it. The command is {UPSTREAM_SCRIPT}; read its SKILL.md and references there before you write a spec."
        ),
        "It needs Node 22.18 to 22.x or 23.6 or later (install it with mise into $AUTOPILOT_TOOLCHAIN_HOME when missing, never globally); its first TLA+ run installs TLC and Java with mise, and Lean 4 mode needs Lean 4.34.1. These need network access; if one is unavailable, say so in couldNotInspect and stop for that chart instead of drawing it another way. --out must be new or empty on every run.".to_string(),
    ]
}

const DRAW_INSTRUCTIONS: [&str; 5] = [
    "Pick what to draw. Read the repository and choose at most 4 components that behave as states and transitions (state machines, protocols, lifecycles, queues, retries, leases, workflows) and where a wrong transition costs the user something. Prefer what the task names; for a change, prefer what its diff touches. Registered models in verification/models.json (the registry) are the first choice: draw their spec and reuse their id as modelId.",
    "For each component write a scoped TLA+ spec, its config and a --view module in a scratch folder outside the repository, following the upstream SKILL.md: every rule the code, its tests or its docs state becomes an INVARIANT, `Next` is a disjunction of named actions, labels are in the operator's words, aim for 20 arrows or fewer. Where a theorem about the code is the better target and a Lean 4 file pinned to 4.34.1 exists, run the Lean mode on it instead and report kind lean.",
    "When the task gives a base and a head, draw each component twice with the same view labels so the two charts line up: the spec written from the code at the base, then the spec written from the code at the head. Check out each side in its own scratch worktree (git worktree add) and never touch the repository's own checkout. Otherwise draw the head (or the default branch) only.",
    "Run the upstream command for each spec and side into its own new --out folder and copy chart.mmd, report.md and the exit code into the output. Exit 1 on TLA+ means a rule broke: that is a finding, not a failure. If a bug path does not occur in the real code, say so in the chart's hidden or leftOut text and treat the model as wrong, never the reverse. A chart the command did not draw is left out of charts and explained in couldNotInspect.",
    OUTPUT,
];

pub fn instructions(task: &str) -> Vec<String> {
    let mut lines = vec![task.to_string()];
    lines.extend(upstream_lines());
    lines.extend(DRAW_INSTRUCTIONS.iter().map(|line| line.to_string()));
    lines
}

/// What the agent wrote in `stategraph.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StategraphOutput {
    pub summary: String,
    pub charted: bool,
    pub charts: Vec<Value>,
    pub could_not_inspect: Vec<String>,
}

pub fn parse_output(output: Option<&Value>) -> Option<StategraphOutput> {
    let value = match output? {
        Value::String(raw) => serde_json::from_str(raw).ok()?,
        other => other.clone(),
    };
    serde_json::from_value(value).ok()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StategraphRun {
    pub id: String,
    pub project_id: String,
    /// `drawn`, `incomplete` (a chart or a tool was missing) or `failed`.
    pub state: String,
    pub summary: String,
    pub source: FormalSource,
    pub at: String,
    pub charts: Vec<StategraphChart>,
    pub problems: Vec<String>,
    pub could_not_inspect: Vec<String>,
}

impl StategraphRun {
    /// Rules the contribution breaks that held at its base, across every chart.
    pub fn newly_broken(&self) -> Vec<(&StategraphChart, &ChartRule)> {
        self.charts.iter().flat_map(|chart| chart.newly_broken().into_iter().map(move |rule| (chart, rule))).collect()
    }

    pub fn broken(&self) -> Vec<(&StategraphChart, &ChartRule)> {
        self.charts.iter().flat_map(|chart| chart.broken().into_iter().map(move |rule| (chart, rule))).collect()
    }

    /// `broken`, `holds` or `drawn`.
    pub fn verdict(&self) -> &'static str {
        if !self.broken().is_empty() {
            "broken"
        } else if self.charts.iter().any(|chart| chart.rules.iter().any(|rule| rule.head.or(rule.base) == Some(RuleOutcome::Holds))) {
            "holds"
        } else {
            "drawn"
        }
    }
}

/// A chart in a listing: everything but the Mermaid, reports and diff, which a reader fetches one run at a time.
pub fn chart_summary(chart: &StategraphChart) -> Value {
    json!({
        "id": chart.id,
        "repository": chart.repository,
        "title": chart.title,
        "modelKind": chart.model_kind,
        "modelId": chart.model_id,
        "covers": chart.covers,
        "hasBase": chart.base.is_some(),
        "hasHead": chart.head.is_some(),
        "states": chart.current().map(|side| side.chart.nodes.len()),
        "arrows": chart.current().map(|side| side.chart.edges.len()),
        "rules": chart.rules,
        "newlyBroken": chart.newly_broken().iter().map(|rule| rule.id.clone()).collect::<Vec<_>>(),
        "changes": chart.changes,
        "leftOut": chart.left_out,
    })
}

pub fn run_summary(run: &StategraphRun) -> Value {
    json!({
        "id": run.id,
        "projectId": run.project_id,
        "at": run.at,
        "state": run.state,
        "verdict": run.verdict(),
        "summary": run.summary,
        "source": run.source,
        "charts": run.charts.iter().map(chart_summary).collect::<Vec<_>>(),
        "problems": run.problems,
        "couldNotInspect": run.could_not_inspect,
    })
}

/// The pull request check as a plain-English sentence for the Activity feed and the PM.
pub fn verdict_sentence(run: &StategraphRun) -> String {
    let newly = run.newly_broken();
    if !newly.is_empty() {
        let first = newly[0];
        let more = if newly.len() > 1 { format!(" and {} more", newly.len() - 1) } else { String::new() };
        let steps = first.1.path.as_ref().map(|path| path.steps.len()).unwrap_or_default();
        return format!("This change breaks a rule that held before: {} ({}){more}. {}", first.1.sentence, first.0.title, if steps > 0 { format!("The shortest way to break it takes {steps} steps.") } else { String::new() }).trim().to_string();
    }
    let broken = run.broken();
    if !broken.is_empty() {
        return format!("{} rule(s) are already broken in the drawn model, for example: {} ({}).", broken.len(), broken[0].1.sentence, broken[0].0.title);
    }
    let changed: usize = run.charts.iter().map(|chart| chart.changes.len()).sum();
    if changed > 0 {
        return format!("The change adds, changes or removes {changed} state(s) or arrow(s); every checked rule holds.");
    }
    "Every checked rule holds.".to_string()
}

fn candidate_findings(run: &StategraphRun) -> Vec<CandidateFinding> {
    run.broken()
        .into_iter()
        .filter(|(chart, _)| chart.model_id.is_none())
        .map(|(chart, rule)| CandidateFinding {
            title: format!("{} · {}", chart.title, rule.sentence),
            paths: chart.covers.clone(),
            rule_at_risk: rule.sentence.clone(),
            evidence: vec![format!(
                "The statechart of {} breaks {} ({}){}.",
                chart.title,
                rule.id,
                rule.name,
                rule.path.as_ref().map(|path| format!(" in {} steps", path.steps.len())).unwrap_or_default()
            )],
            risk: "high".into(),
            cost: "small".into(),
        })
        .collect()
}

pub async fn queue_run(db: &PgPool, project_id: &str, task: String, source: FormalSource, title: &str, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<String, String>> {
    let readable = node_kit::project_remotes(db, project_id).await?;
    if readable.is_empty() {
        return Ok(Err("The project has no repository with a remote to draw.".into()));
    }
    let mut objective = node_kit::remotes_objective(&readable);
    objective.push(format!("Registry file to reuse: {REGISTRY_PATH}."));
    objective.push(task.clone());
    let turn = NodeTurn {
        agent: STATEGRAPH_AGENT,
        project_id: project_id.to_string(),
        workstream_id: source.workstream_id.clone(),
        task_id: source.task_id.clone(),
        title: js::truncate(title, 200),
        objective: objective.join("\n"),
        instructions: instructions(&task),
    };
    let id = match node_kit::queue_node_turn(db, turn, node, "Statechart").await? {
        Ok(id) => id,
        Err(error) => return Ok(Err(error)),
    };
    FormalStore::new(db).remember_turn(project_id, &FormalSource { turn_id: id.clone(), ..source }).await?;
    Ok(Ok(id))
}

/// A pull request event: draw the base and the head of the change.
pub async fn on_change(db: &PgPool, project_id: &str, payload: &Value, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<String, String>> {
    let title = text(payload, "title").unwrap_or_else(|| "the change".into());
    let number = payload.get("number").and_then(Value::as_i64);
    let base = text(payload, "base").unwrap_or_else(|| "main".into());
    let head = text(payload, "head");
    let task = [
        format!("Change: {title}"),
        number.map(|number| format!("Pull request #{number}")).unwrap_or_default(),
        text(payload, "url").unwrap_or_default(),
        format!("Base: {base}"),
        head.map(|head| format!("Head: {head}")).unwrap_or_default(),
        "Draw what the change adds, changes or removes: the states and arrows at the base and at the head, and every rule that breaks at the head.".into(),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let source = FormalSource {
        kind: "stategraph-change".into(),
        turn_id: String::new(),
        workstream_id: text(payload, "workstreamId"),
        task_id: text(payload, "taskId"),
        title: Some(title.clone()),
        number,
        url: text(payload, "url"),
    };
    queue_run(db, project_id, task, source, &format!("Statechart of {title}"), node).await
}

/// A request for the codebase as it is, or for one branch against its base.
pub async fn on_request(db: &PgPool, project_id: &str, input: &Value, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<String, String>> {
    let arg = |name: &str| text(input, name);
    let scope = arg("scope");
    let (base, head) = (arg("base"), arg("head"));
    let mut lines = Vec::new();
    match (&base, &head) {
        (Some(base), Some(head)) => lines.push(format!("Compare the branch {head} with its base {base}: draw both and show what the branch adds, changes or removes.")),
        (None, Some(head)) => lines.push(format!("Draw the branch {head} against each repository's default branch.")),
        _ => lines.push("Draw the codebase as it is on each repository's default branch, to explore how it behaves.".to_string()),
    }
    lines.push(match &scope {
        Some(scope) => format!("Scope: {scope}"),
        None => "Scope: the components that matter most.".to_string(),
    });
    if let Some(repository) = arg("repository") {
        lines.push(format!("Only the repository {repository}."));
    }
    let title = match (&head, &scope) {
        (Some(head), _) => format!("Statechart of {head}"),
        (None, Some(scope)) => format!("Statechart: {scope}"),
        _ => "Statechart of the codebase".to_string(),
    };
    let source = FormalSource { kind: "stategraph".into(), turn_id: String::new(), workstream_id: arg("workstreamId"), task_id: None, title: Some(title.clone()), number: None, url: None };
    queue_run(db, project_id, lines.join("\n"), source, &title, node).await
}

/// A failed or unreadable turn is a failed run and nothing else.
pub async fn record_turn(db: &PgPool, result: &Value, now: &str) -> Result<Option<StategraphRun>> {
    let store = FormalStore::new(db);
    let (project_id, turn_id) = (text(result, "projectId").unwrap_or_default(), text(result, "turnId").unwrap_or_default());
    let Some(source) = store.recall_turn(&project_id, &turn_id).await? else {
        return Ok(None);
    };
    let recorded = record_with(&store, result, &project_id, &turn_id, source, now).await;
    store.forget_turn(&project_id, &turn_id).await.ok();
    Ok(recorded.ok())
}

async fn record_with(store: &FormalStore<'_>, result: &Value, project_id: &str, turn_id: &str, source: FormalSource, now: &str) -> Result<StategraphRun> {
    let run = |state: &str, summary: String, charts, problems, could_not_inspect| StategraphRun {
        id: turn_id.to_string(),
        project_id: project_id.to_string(),
        state: state.to_string(),
        summary,
        source: source.clone(),
        at: now.to_string(),
        charts,
        problems,
        could_not_inspect,
    };
    let status = result.get("status").and_then(Value::as_str).unwrap_or_default();
    let parsed = if status == "completed" { parse_output(result.get("output")) } else { None };
    let Some(output) = parsed else {
        let why = if status != "completed" { text(result, "error").unwrap_or_else(|| format!("The turn {status}.")) } else { "The agent finished without a readable stategraph.json.".into() };
        let saved = run("failed", why, Vec::new(), Vec::new(), Vec::new());
        store.put_stategraph(&saved).await?;
        return Ok(saved);
    };
    let (charts, problems) = read_charts(&output.charts);
    let state = if !output.charted || charts.is_empty() {
        "failed"
    } else if problems.is_empty() && output.could_not_inspect.is_empty() {
        "drawn"
    } else {
        "incomplete"
    };
    let saved = run(state, js::truncate(&output.summary, MAX_CHART_TEXT), charts, problems, output.could_not_inspect);
    store.put_stategraph(&saved).await?;
    let registry = store.registry(project_id).await?;
    store.add_candidates(project_id, &candidate_findings(&saved), registry.as_ref(), &saved.source, now).await?;
    Ok(saved)
}

fn filter_runs(runs: Vec<StategraphRun>, workstream: Option<&str>, number: Option<i64>) -> Vec<StategraphRun> {
    runs.into_iter()
        .filter(|run| workstream.is_none_or(|id| run.source.workstream_id.as_deref() == Some(id)))
        .filter(|run| number.is_none_or(|number| run.source.number == Some(number)))
        .collect()
}

/// The runs of a project, newest first, narrowed to one workstream or pull request on request.
pub async fn runs(db: &PgPool, project_id: &str, workstream: Option<&str>, number: Option<i64>) -> Result<Vec<StategraphRun>> {
    Ok(filter_runs(FormalStore::new(db).stategraphs(project_id).await?, workstream, number))
}

pub async fn run_of(db: &PgPool, project_id: &str, id: &str) -> Result<Option<StategraphRun>> {
    FormalStore::new(db).stategraph(project_id, id).await
}

/// The `graphs` tool: summaries, or one run in full with its charts, diff and bug paths.
pub async fn graphs_tool(db: &PgPool, project_id: &str, input: &Value) -> Result<Value> {
    let arg = |name: &str| text(input, name);
    if let Some(id) = arg("id") {
        return Ok(match run_of(db, project_id, &id).await? {
            Some(run) => json!({ "run": run, "verdict": verdict_sentence(&run) }),
            None => refused("That chart run does not exist."),
        });
    }
    let found = runs(db, project_id, arg("workstreamId").as_deref(), input.get("number").and_then(Value::as_i64)).await?;
    Ok(json!({ "runs": found.iter().take(10).map(|run| json!({ "run": run_summary(run), "verdict": verdict_sentence(run) })).collect::<Vec<_>>() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_with(rules_head: &str) -> StategraphRun {
        let (charts, problems) = read_charts(&[json!({
            "title": "Rate limiter",
            "repository": "notes-api",
            "covers": ["src/limiter.ts"],
            "rules": [{ "name": "NeverOver", "sentence": "A key never gets more than the limit" }],
            "base": { "ref": "main", "mermaid": "stateDiagram-v2\n  s0: Accepting requests\n  [*] --> s0", "report": "# R\n\nTLC reached 2 states and 2 steps.\n\n## Rules that hold\nNeverOver" },
            "head": { "ref": "feature", "mermaid": "stateDiagram-v2\n  s0: Accepting requests\n  s1: Too many allowed\n  [*] --> s0\n  s0 --> s1: two race\n  class s1 breaks", "report": rules_head }
        })]);
        assert!(problems.is_empty(), "{problems:?}");
        StategraphRun {
            id: "turn_1".into(),
            project_id: "proj_1".into(),
            state: "drawn".into(),
            summary: String::new(),
            source: FormalSource { kind: "stategraph-change".into(), turn_id: "turn_1".into(), workstream_id: Some("ws_1".into()), task_id: None, title: None, number: Some(7), url: None },
            at: "2026-12-14T00:00:00Z".into(),
            charts,
            problems,
            could_not_inspect: Vec::new(),
        }
    }

    const BROKEN: &str = "# R\n\nTLC reached 3 states and 3 steps.\n\n## NeverOver breaks\n\n1. Accepting requests\n2. two race: Too many allowed\n";

    #[test]
    fn a_rule_the_change_breaks_is_named_in_the_verdict_and_becomes_a_candidate() {
        let run = run_with(BROKEN);
        assert_eq!(run.verdict(), "broken");
        assert!(verdict_sentence(&run).starts_with("This change breaks a rule that held before: A key never gets more than the limit"));
        let findings = candidate_findings(&run);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].paths, vec!["src/limiter.ts"]);
    }

    #[test]
    fn a_change_that_breaks_nothing_says_what_it_changed() {
        let run = run_with("# R\n\nTLC reached 3 states and 3 steps.\n\n## Rules that hold\nNeverOver");
        assert_eq!(run.verdict(), "holds");
        assert!(verdict_sentence(&run).contains("every checked rule holds"));
        assert!(candidate_findings(&run).is_empty());
    }

    #[test]
    fn a_registered_model_is_not_proposed_again() {
        let mut run = run_with(BROKEN);
        run.charts[0].model_id = Some("leases".into());
        assert!(candidate_findings(&run).is_empty());
    }

    #[test]
    fn runs_are_narrowed_by_workstream_and_pull_request() {
        let run = run_with(BROKEN);
        assert_eq!(filter_runs(vec![run.clone()], Some("ws_1"), Some(7)).len(), 1);
        assert!(filter_runs(vec![run.clone()], Some("ws_2"), None).is_empty());
        assert!(filter_runs(vec![run], None, Some(8)).is_empty());
    }

    #[test]
    fn the_output_is_read_from_a_string_or_an_object() {
        let value = json!({ "summary": "s", "charted": true, "charts": [] });
        assert!(parse_output(Some(&value)).unwrap().charted);
        assert!(parse_output(Some(&Value::String(value.to_string()))).unwrap().charted);
        assert!(parse_output(None).is_none());
    }

    #[test]
    fn the_task_carries_the_pinned_upstream_commit() {
        let lines = instructions("Task");
        assert!(lines.iter().any(|line| line.contains(UPSTREAM_COMMIT) && line.contains("LICENSE")));
        assert_eq!(lines[0], "Task");
    }
}
