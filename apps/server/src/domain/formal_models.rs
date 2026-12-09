//! A project's registered formal models and what one after-run check of them
//! concluded. Pure: the formal verification plugin records it and its
//! tools show it, from the same answers.
//!
//! A repository registers its models in [`REGISTRY_PATH`]: for each, the
//! code paths it covers, its own files, the command that checks it and the
//! commit it was last confirmed against (its pin). After a change request
//! touches those paths, an agent runs the check and writes `formal.json`
//! ([`FormalOutput`]); [`assess`] turns that into pass, warn or stale per
//! model. Stale means covered code changed while neither the model's files
//! nor its pin did. None of it blocks a ticket or a merge.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::path_glob::path_matches;

/// The registry file, at the root of each repository that has models.
pub const REGISTRY_PATH: &str = "verification/models.json";
/// The capability of the node that checks the models after a run.
pub const AFTER_RUN: &str = "formal.after_run";
/// The plugin whose storage keeps dismissals, checks, candidates and upkeep.
pub const FORMAL_PLUGIN_ID: &str = "autopilot.formal-verification";
/// Where a dismissed drift is kept, keyed `<project>:<workstream>:<model>`.
pub const DISMISSALS: &str = "dismissals";
/// The upkeep a model may cost per pull request before it is flagged, in minutes.
pub const UPKEEP_BUDGET_MINUTES: f64 = 60.0;

/// One registered model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormalModel {
    pub id: String,
    pub title: String,
    #[serde(default = "tla")]
    pub kind: String,
    /// Globs of the code the model describes.
    pub covers: Vec<String>,
    /// Globs of the model's own files (spec, configs, check script, README).
    #[serde(default)]
    pub files: Vec<String>,
    /// The command, run from the repository root, that checks the model.
    pub check: String,
    /// What the check needs installed, in words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup: Option<String>,
    /// The file that states the model's assumptions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assumptions: Option<String>,
    /// The commit the model was last confirmed against.
    pub pin: String,
}

fn tla() -> String {
    "tla+".into()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Registry {
    pub version: u32,
    pub models: Vec<FormalModel>,
}

impl FormalModel {
    /// Whether `path` is one of the model's own files.
    pub fn owns(&self, path: &str) -> bool {
        self.files.iter().any(|glob| path_matches(glob, path))
    }

    /// Whether `path` is code the model covers (and not the model itself).
    pub fn covers_path(&self, path: &str) -> bool {
        !self.owns(path) && self.covers.iter().any(|glob| path_matches(glob, path))
    }
}

fn model_id(id: &str) -> bool {
    (1..=60).contains(&id.len()) && id.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '-')
}

fn pin(value: &str) -> bool {
    (7..=40).contains(&value.len()) && value.chars().all(|char| char.is_ascii_hexdigit())
}

/// The registry, or why it cannot be used: every model needs an id, a title,
/// covered paths, a check command and a pinned commit, and ids are unique.
pub fn parse_registry(value: &Value) -> Result<Registry, String> {
    let registry: Registry = serde_json::from_value(value.clone()).map_err(|error| format!("{REGISTRY_PATH} is not a registry: {error}"))?;
    if registry.version != 1 {
        return Err(format!("{REGISTRY_PATH} has version {}; this Autopilot reads version 1.", registry.version));
    }
    if registry.models.len() > 50 {
        return Err(format!("{REGISTRY_PATH} registers more than 50 models."));
    }
    let mut seen: Vec<&str> = Vec::new();
    for model in &registry.models {
        let named = |why: &str| format!("Model \"{}\" in {REGISTRY_PATH}: {why}", model.id);
        if !model_id(&model.id) {
            return Err(named("its id is 1 to 60 lowercase letters, digits and dashes"));
        }
        if seen.contains(&model.id.as_str()) {
            return Err(named("another model has the same id"));
        }
        seen.push(&model.id);
        if model.title.trim().is_empty() || model.check.trim().is_empty() {
            return Err(named("it needs a title and a check command"));
        }
        if model.covers.is_empty() || model.covers.iter().any(|glob| glob.trim().is_empty()) {
            return Err(named("it needs the code paths it covers"));
        }
        if !pin(&model.pin) {
            return Err(named("its pin is the commit it was last confirmed against (7 to 40 hex digits)"));
        }
    }
    Ok(registry)
}

/// The models a change to `paths` concerns: its covered code or its own files changed.
pub fn touched<'a>(registry: &'a Registry, paths: &[String]) -> Vec<&'a FormalModel> {
    registry.models.iter().filter(|model| paths.iter().any(|path| model.covers_path(path) || model.owns(path))).collect()
}

/* What the agent wrote ------------------------------------------------ */

/// One line of a model's check: what it had to give and what it gave.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckLine {
    pub check: String,
    pub expected: String,
    pub actual: String,
    pub ok: bool,
}

/// One of the model's stated assumptions, judged against the change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AssumptionCheck {
    pub assumption: String,
    /// `holds`, `broken` or `unclear`.
    pub status: String,
    pub evidence: String,
}

/// What the agent did with one model.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelRun {
    pub id: String,
    pub ran: bool,
    pub exit_code: Option<i64>,
    pub duration_seconds: Option<f64>,
    pub results: Vec<CheckLine>,
    pub note: String,
    pub assumptions: Vec<AssumptionCheck>,
    /// Minutes the change's author spent keeping the model in step, when the change updated it.
    pub upkeep_minutes: Option<f64>,
    pub upkeep_how: String,
}

/// Code the agent proposes for a model of its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CandidateFinding {
    pub title: String,
    pub paths: Vec<String>,
    pub rule_at_risk: String,
    pub evidence: Vec<String>,
    /// `high`, `medium` or `low`.
    pub risk: String,
    /// `small`, `medium` or `large`.
    pub cost: String,
}

/// The agent's `formal.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FormalOutput {
    pub checked: bool,
    pub summary: String,
    pub changed_paths: Vec<String>,
    pub registry_at_head: Option<Value>,
    pub registry_at_base: Option<Value>,
    pub models: Vec<ModelRun>,
    pub candidates: Vec<CandidateFinding>,
    pub could_not_inspect: Vec<String>,
}

pub const RISKS: [&str; 3] = ["high", "medium", "low"];
pub const COSTS: [&str; 3] = ["small", "medium", "large"];

/// `formal.json`, or none when it is not one (no summary).
pub fn parse_output(output: Option<&Value>) -> Option<FormalOutput> {
    let value = match output? {
        Value::String(text) => serde_json::from_str::<Value>(text).ok()?,
        value => value.clone(),
    };
    let mut output = serde_json::from_value::<FormalOutput>(value).ok()?;
    if output.summary.trim().is_empty() {
        return None;
    }
    output.changed_paths.truncate(2000);
    output.models.truncate(50);
    output.candidates.retain(|candidate| !candidate.title.trim().is_empty() && !candidate.paths.is_empty() && !candidate.rule_at_risk.trim().is_empty());
    for candidate in &mut output.candidates {
        if !RISKS.contains(&candidate.risk.as_str()) {
            candidate.risk = "medium".into();
        }
        if !COSTS.contains(&candidate.cost.as_str()) {
            candidate.cost = "medium".into();
        }
    }
    output.candidates.truncate(20);
    Some(output)
}

/* What it concluded --------------------------------------------------- */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Pass,
    /// The check ran and something differed from what it must give.
    Warn,
    /// The check could not run.
    NotRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatus {
    Pass,
    Warn,
    Stale,
}

impl ModelStatus {
    pub const fn label(self) -> &'static str {
        match self {
            ModelStatus::Pass => "pass",
            ModelStatus::Warn => "warn",
            ModelStatus::Stale => "stale",
        }
    }
}

/// One model after one change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelVerdict {
    pub id: String,
    pub title: String,
    pub status: ModelStatus,
    pub check: CheckState,
    /// Covered code the change touched.
    pub covered_changed: Vec<String>,
    /// The change edited the model's files or moved its pin.
    pub model_updated: bool,
    /// Covered code changed while the model and its pin did not.
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed: Option<String>,
    /// Check lines that gave something other than they must: a mutation no longer caught is drift.
    pub drift: Vec<String>,
    /// Stated assumptions the change breaks or puts in doubt.
    pub assumptions: Vec<String>,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_seconds: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upkeep_minutes: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Assessment {
    pub verdicts: Vec<ModelVerdict>,
    /// Why the registry at the change's head could not be used.
    pub registry_problem: Option<String>,
}

fn run_check(run: Option<&ModelRun>) -> (CheckState, Vec<String>) {
    let Some(run) = run.filter(|run| run.ran) else { return (CheckState::NotRun, Vec::new()) };
    let drift: Vec<String> = run
        .results
        .iter()
        .filter(|line| !line.ok)
        .map(|line| format!("{}: {} (must give {})", line.check.trim(), line.actual.trim(), line.expected.trim()))
        .collect();
    let state = if run.exit_code == Some(0) && drift.is_empty() { CheckState::Pass } else { CheckState::Warn };
    (state, drift)
}

/// Pass, warn or stale for every registered model the change concerns.
/// `dismissed` is `(model id, reason)` for drift a person said does not
/// affect the model.
pub fn assess(output: &FormalOutput, dismissed: &[(String, String)]) -> Assessment {
    let parsed = |value: &Option<Value>| value.as_ref().map(parse_registry);
    let base = parsed(&output.registry_at_base).and_then(Result::ok);
    let (registry, registry_problem) = match parsed(&output.registry_at_head) {
        Some(Ok(registry)) => (Some(registry), None),
        Some(Err(problem)) => (base.clone(), Some(problem)),
        None => (base.clone(), None),
    };
    let Some(registry) = registry else { return Assessment { verdicts: Vec::new(), registry_problem } };
    let paths = &output.changed_paths;
    let verdicts = registry
        .models
        .iter()
        .filter_map(|model| {
            let covered_changed: Vec<String> = paths.iter().filter(|path| model.covers_path(path)).cloned().collect();
            let files_changed = paths.iter().any(|path| model.owns(path));
            let base_pin = base.as_ref().map(|base| base.models.iter().find(|known| known.id == model.id).map(|known| known.pin.as_str()));
            let pin_moved = match base_pin {
                Some(Some(pin)) => pin != model.pin,
                // A model the base did not register is registered by this change.
                Some(None) => true,
                // No registry at the base, or none readable: the change wrote it.
                None => paths.iter().any(|path| path == REGISTRY_PATH),
            };
            let model_updated = files_changed || pin_moved;
            if covered_changed.is_empty() && !model_updated {
                return None;
            }
            let run = output.models.iter().find(|run| run.id == model.id);
            let (check, drift) = run_check(run);
            let stale = !covered_changed.is_empty() && !model_updated;
            let dismissal = dismissed.iter().find(|(id, _)| id == &model.id).map(|(_, reason)| reason.clone()).filter(|_| stale);
            let status = if stale && dismissal.is_none() {
                ModelStatus::Stale
            } else if check == CheckState::Pass {
                ModelStatus::Pass
            } else {
                ModelStatus::Warn
            };
            let assumptions = run
                .map(|run| {
                    run.assumptions
                        .iter()
                        .filter(|check| check.status != "holds")
                        .map(|check| format!("{} ({}): {}", check.assumption.trim(), if check.status == "broken" { "broken" } else { "unclear" }, check.evidence.trim()))
                        .collect()
                })
                .unwrap_or_default();
            Some(ModelVerdict {
                id: model.id.clone(),
                title: model.title.clone(),
                status,
                check,
                covered_changed,
                model_updated,
                stale,
                dismissed: dismissal,
                drift,
                assumptions,
                note: run.map(|run| run.note.trim().to_string()).unwrap_or_default(),
                check_seconds: run.and_then(|run| run.duration_seconds),
                upkeep_minutes: run.filter(|_| model_updated).and_then(|run| run.upkeep_minutes),
            })
        })
        .collect();
    Assessment { verdicts, registry_problem }
}

/* Upkeep and candidates ----------------------------------------------- */

/// What keeping one model in step has cost over the changes that updated it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Upkeep {
    pub model: String,
    /// Changes that updated the model and said what it took.
    pub changes: usize,
    pub total_minutes: f64,
    pub mean_minutes: f64,
    pub max_minutes: f64,
    /// Whether the mean is above [`UPKEEP_BUDGET_MINUTES`].
    pub over_budget: bool,
}

/// Upkeep per model from the verdicts of past changes, models in first-seen order.
pub fn upkeep_summary<'a>(verdicts: impl IntoIterator<Item = &'a ModelVerdict>) -> Vec<Upkeep> {
    let mut minutes: Vec<(String, Vec<f64>)> = Vec::new();
    for verdict in verdicts {
        let Some(spent) = verdict
            .upkeep_minutes
            .filter(|spent| spent.is_finite() && *spent >= 0.0)
        else {
            continue;
        };
        match minutes.iter_mut().find(|(id, _)| id == &verdict.id) {
            Some((_, spent_on)) => spent_on.push(spent),
            None => minutes.push((verdict.id.clone(), vec![spent])),
        }
    }
    minutes
        .into_iter()
        .map(|(model, spent)| {
            let total: f64 = spent.iter().sum();
            let mean = total / spent.len() as f64;
            Upkeep {
                model,
                changes: spent.len(),
                total_minutes: total,
                mean_minutes: mean,
                max_minutes: spent.iter().cloned().fold(0.0, f64::max),
                over_budget: mean > UPKEEP_BUDGET_MINUTES,
            }
        })
        .collect()
}

fn position(order: &[&str], value: &str) -> usize {
    order
        .iter()
        .position(|known| *known == value)
        .unwrap_or(order.len())
}

/// Sort key for a shortlist: highest risk first, then the cheapest to build.
pub fn candidate_rank(candidate: &CandidateFinding) -> (usize, usize) {
    (
        position(&RISKS, &candidate.risk),
        position(&COSTS, &candidate.cost),
    )
}

/// Whether a candidate's code is already covered by a registered model.
pub fn already_modelled(registry: &Registry, candidate: &CandidateFinding) -> bool {
    candidate
        .paths
        .iter()
        .all(|path| registry.models.iter().any(|model| model.covers_path(path)))
}

/* The cheap screen before any agent runs ------------------------------ */

/// Words that mark protocol-shaped code: leases, locks, epochs, retries,
/// idempotency keys, state machines, queues and recovery.
const PROTOCOL_WORDS: [(&str, &str); 12] = [
    ("lease", r"\blease"),
    ("lock", r"\b(lock|locks|locked|locking|mutex|rwlock|advisory)\b"),
    ("epoch", r"\b(epoch|fence|fencing|generation)\b"),
    ("retry", r"\b(retry|retries|retried|backoff)"),
    ("idempotency", r"idempoten"),
    ("state machine", r"(state[ _-]?machine|\btransition(s|ed)?\b)"),
    ("queue", r"\b(queue|queued|dequeue|enqueue)"),
    ("recovery", r"\b(recover|recovery|recovering)\b"),
    ("heartbeat", r"\bheartbeat"),
    ("reconnect", r"\b(reconnect|adopt|adoption)"),
    ("delivery", r"(exactly[ _-]?once|at[ _-]?least[ _-]?once|at[ _-]?most[ _-]?once)"),
    ("claim", r"\b(claim|claimed|compare[ _-]?and[ _-]?swap|for update skip locked)\b"),
];

/// Files whose words say nothing about a protocol.
const NOT_CODE: [&str; 10] = ["**/*.md", "**/*.lock", "**/*.json", "**/*.yaml", "**/*.yml", "**/*.txt", "**/*.svg", "**/*.png", "**/fixtures/**", "**/docs/**"];

fn code_path(path: &str) -> bool {
    !NOT_CODE.iter().any(|glob| path_matches(glob, path))
}

/// The protocol words found in the code lines a patch adds or removes, and
/// in the code paths it names, as `(word, path)` with each word once.
pub fn protocol_screen(paths: &[String], patch: &str) -> Vec<(String, String)> {
    let patterns: Vec<(&str, regex::Regex)> =
        PROTOCOL_WORDS.iter().map(|(word, pattern)| (*word, regex::RegexBuilder::new(pattern).case_insensitive(true).build().expect("valid pattern"))).collect();
    let mut hits: Vec<(String, String)> = Vec::new();
    let mut note = |text: &str, path: &str| {
        for (word, pattern) in &patterns {
            if !hits.iter().any(|(known, _)| known == word) && pattern.is_match(text) {
                hits.push((word.to_string(), path.to_string()));
            }
        }
    };
    for path in paths.iter().filter(|path| code_path(path)) {
        note(path, path);
    }
    let mut current = String::new();
    for line in patch.lines() {
        if let Some(header) = line.strip_prefix("diff --git ") {
            current = header.rsplit(" b/").next().unwrap_or_default().to_string();
            continue;
        }
        if line.starts_with("+++") || line.starts_with("---") || !code_path(&current) {
            continue;
        }
        if let Some(changed) = line.strip_prefix('+').or_else(|| line.strip_prefix('-')) {
            note(changed, &current);
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn registry(pin: &str) -> Value {
        json!({ "version": 1, "models": [{
            "id": "worker-lease", "title": "Worker lease",
            "covers": ["apps/worker/src/lease.rs", "apps/server/src/domain/lease_*.rs"],
            "files": ["verification/leases/**"], "check": "verification/leases/check.sh", "pin": pin,
        }] })
    }

    const PIN: &str = "573587e71722006fcd69fe0352d93002f9c73943";

    fn output(paths: &[&str], head: Value, base: Value, run: Option<Value>) -> FormalOutput {
        let mut value = json!({ "checked": true, "summary": "Ran it.", "changedPaths": paths, "registryAtHead": head, "registryAtBase": base });
        if let Some(run) = run {
            value["models"] = json!([run]);
        }
        parse_output(Some(&value)).unwrap()
    }

    fn passed() -> Value {
        json!({ "id": "worker-lease", "ran": true, "exitCode": 0, "results": [{ "check": "M1", "expected": "PlatformNeverEndsARun", "actual": "breaks PlatformNeverEndsARun in 3 steps", "ok": true }] })
    }

    #[test]
    fn the_registry_names_paths_a_check_and_a_pin() {
        let parsed = parse_registry(&registry(PIN)).unwrap();
        assert_eq!(parsed.models[0].kind, "tla+");
        assert!(parsed.models[0].covers_path("apps/server/src/domain/lease_fence.rs"));
        assert!(!parsed.models[0].covers_path("verification/leases/check.sh"), "the model's own files are not covered code");
        assert!(parsed.models[0].owns("verification/leases/WorkerLease.tla"));
        let mut bad = registry("main");
        assert!(parse_registry(&bad).unwrap_err().contains("its pin"));
        bad = registry(PIN);
        bad["models"][0]["covers"] = json!([]);
        assert!(parse_registry(&bad).unwrap_err().contains("code paths"));
        bad = registry(PIN);
        bad["models"] = json!([bad["models"][0].clone(), bad["models"][0].clone()]);
        assert!(parse_registry(&bad).unwrap_err().contains("same id"));
        assert!(parse_registry(&json!({ "version": 2, "models": [] })).is_err());
    }

    #[test]
    fn the_repository_registry_parses_and_covers_the_lease_code() {
        let file: Value = serde_json::from_str(include_str!("../../../../verification/models.json")).unwrap();
        let parsed = parse_registry(&file).unwrap();
        let lease = parsed.models.iter().find(|model| model.id == "worker-lease").unwrap();
        assert!(lease.covers_path("apps/server/src/domain/lease_fence.rs"));
        assert!(lease.owns("verification/leases/check.sh"));
        assert_eq!(touched(&parsed, &["apps/worker/src/control.rs".into()]).len(), 1);
        assert!(touched(&parsed, &["apps/native/src/main.rs".into()]).is_empty());
    }

    #[test]
    fn covered_code_changed_without_the_model_or_its_pin_is_stale() {
        let out = output(&["apps/worker/src/lease.rs"], registry(PIN), registry(PIN), Some(passed()));
        let verdict = &assess(&out, &[]).verdicts[0];
        assert_eq!((verdict.status, verdict.check, verdict.stale), (ModelStatus::Stale, CheckState::Pass, true));
        assert_eq!(verdict.covered_changed, ["apps/worker/src/lease.rs"]);

        // Updating the model, or moving its pin, keeps it in step.
        let updated = output(&["apps/worker/src/lease.rs", "verification/leases/WorkerLease.tla"], registry(PIN), registry(PIN), Some(passed()));
        assert_eq!(assess(&updated, &[]).verdicts[0].status, ModelStatus::Pass);
        let pinned = output(&["apps/worker/src/lease.rs", REGISTRY_PATH], registry("abcdef1"), registry(PIN), Some(passed()));
        assert!(assess(&pinned, &[]).verdicts[0].model_updated);

        // A person can say the change does not affect the model.
        let dismissed = assess(&out, &[("worker-lease".into(), "Only the forge auth note changed.".into())]);
        assert_eq!((dismissed.verdicts[0].status, dismissed.verdicts[0].dismissed.as_deref()), (ModelStatus::Pass, Some("Only the forge auth note changed.")));
    }

    #[test]
    fn a_mutation_that_stops_failing_or_a_check_that_did_not_run_warns() {
        let mut run = passed();
        run["exitCode"] = json!(1);
        run["results"][0] = json!({ "check": "M1_disconnect_expires", "expected": "PlatformNeverEndsARun", "actual": "pass", "ok": false });
        let out = output(&["verification/leases/WorkerLease.tla"], registry(PIN), registry(PIN), Some(run));
        let verdict = &assess(&out, &[]).verdicts[0];
        assert_eq!((verdict.status, verdict.check), (ModelStatus::Warn, CheckState::Warn));
        assert_eq!(verdict.drift, ["M1_disconnect_expires: pass (must give PlatformNeverEndsARun)"]);

        let not_run = output(&["verification/leases/WorkerLease.tla"], registry(PIN), registry(PIN), Some(json!({ "id": "worker-lease", "ran": false, "note": "No Java." })));
        let verdict = &assess(&not_run, &[]).verdicts[0];
        assert_eq!((verdict.status, verdict.check, verdict.note.as_str()), (ModelStatus::Warn, CheckState::NotRun, "No Java."));
        assert_eq!(assess(&output(&["verification/leases/README.md"], registry(PIN), registry(PIN), None), &[]).verdicts[0].check, CheckState::NotRun);
    }

    #[test]
    fn a_change_outside_every_model_concerns_none_and_a_new_registration_is_an_update() {
        assert!(assess(&output(&["apps/native/src/main.rs"], registry(PIN), registry(PIN), None), &[]).verdicts.is_empty());
        let registered = output(&[REGISTRY_PATH], registry(PIN), Value::Null, Some(passed()));
        let verdict = &assess(&registered, &[]).verdicts[0];
        assert_eq!((verdict.status, verdict.model_updated), (ModelStatus::Pass, true));
        let broken = output(&[REGISTRY_PATH], json!({ "version": 1, "models": [{ "id": "x" }] }), Value::Null, None);
        assert!(assess(&broken, &[]).registry_problem.unwrap().contains("not a registry"));
    }

    #[test]
    fn broken_or_unclear_assumptions_are_named_and_upkeep_counts_only_for_an_update() {
        let mut run = passed();
        run["assumptions"] = json!([
            { "assumption": "Atomic steps", "status": "holds", "evidence": "One statement." },
            { "assumption": "One run", "status": "broken", "evidence": "The diff leases two runs at once." },
        ]);
        run["upkeepMinutes"] = json!(25);
        let out = output(&["apps/worker/src/lease.rs", "verification/leases/WorkerLease.tla"], registry(PIN), registry(PIN), Some(run.clone()));
        let verdict = &assess(&out, &[]).verdicts[0];
        assert_eq!(verdict.assumptions, ["One run (broken): The diff leases two runs at once."]);
        assert_eq!(verdict.upkeep_minutes, Some(25.0));
        let stale = output(&["apps/worker/src/lease.rs"], registry(PIN), registry(PIN), Some(run));
        assert_eq!(assess(&stale, &[]).verdicts[0].upkeep_minutes, None);
    }

    #[test]
    fn the_screen_finds_protocol_words_in_code_and_not_in_docs_or_lockfiles() {
        let patch = "diff --git a/src/jobs.rs b/src/jobs.rs\n+++ b/src/jobs.rs\n+    let lease = claim(job, epoch + 1);\n+    retry_with_backoff(3);\n diff\ndiff --git a/README.md b/README.md\n+++ b/README.md\n+The queue recovers after a restart.\ndiff --git a/Cargo.lock b/Cargo.lock\n+name = \"parking_lot\" # lock\n";
        let hits = protocol_screen(&["src/jobs.rs".into(), "README.md".into(), "Cargo.lock".into()], patch);
        let words: Vec<&str> = hits.iter().map(|(word, _)| word.as_str()).collect();
        assert_eq!(words, ["lease", "epoch", "claim", "retry"]);
        assert!(hits.iter().all(|(_, path)| path == "src/jobs.rs"));
        assert!(protocol_screen(&["src/ui/button.rs".into()], "diff --git a/src/ui/button.rs b/src/ui/button.rs\n+    let colour = theme.accent;\n").is_empty());
        assert!(!protocol_screen(&["apps/worker/src/lease.rs".into()], "").is_empty(), "a path names it too");
    }

    #[test]
    fn unreadable_output_and_candidates_without_paths_are_dropped() {
        assert!(parse_output(Some(&json!({ "checked": true }))).is_none());
        let out = parse_output(Some(&json!({ "checked": true, "summary": "x", "candidates": [
            { "title": "Job claim", "paths": ["src/jobs.rs"], "ruleAtRisk": "A job runs once.", "risk": "urgent", "cost": "tiny" },
            { "title": "No paths", "paths": [], "ruleAtRisk": "x" },
        ] }))).unwrap();
        assert_eq!(out.candidates.len(), 1);
        assert_eq!((out.candidates[0].risk.as_str(), out.candidates[0].cost.as_str()), ("medium", "medium"));
    }
}
