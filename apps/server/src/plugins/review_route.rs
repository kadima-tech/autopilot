//! The review decision, kept apart from workflow plumbing: a project's
//! policy, the risk rules, the classification of a change by its paths, and
//! the router that turns a signal plus the previous decision into the next
//! auditable step. Callers pass a change and a policy and get the next state.

use autopilot_contracts::js;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    fn as_str(self) -> &'static str {
        match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    AgentReview,
    HumanReview,
    WaitingOnCi,
    ChangesRequested,
    Commented,
    Approved,
    Merged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewAction {
    RouteAgent,
    RouteHuman,
    RequestChanges,
    Comment,
    Approve,
    ApproveAndMerge,
    WaitForCi,
    Hold,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalKind {
    PackageReady,
    Ci,
    Verdict,
    Human,
}

/// The existing board column a review state sits on. Not a new column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BoardStatus {
    InReview,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictOutcome {
    Approve,
    RequestChanges,
    Comment,
}

/// CI as the caller knows it. `None` means the caller did not report any.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageCi {
    Red,
    Green,
    Pending,
    None,
}

impl PackageCi {
    pub fn parse(text: &str) -> Option<PackageCi> {
        match text {
            "red" => Some(PackageCi::Red),
            "green" => Some(PackageCi::Green),
            "pending" => Some(PackageCi::Pending),
            "none" => Some(PackageCi::None),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiScope {
    PullRequest,
    Main,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewReason {
    pub rule_id: String,
    pub risk: Risk,
    pub reason: String,
    pub paths: Vec<String>,
}

/// One changed work package: a pull request, or the branch that will become one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkPackage {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ci: Option<PackageCi>,
}

/// What the review agent concluded. `verified`: it ran the product and checked the change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewVerdict {
    pub outcome: VerdictOutcome,
    pub summary: String,
    pub verified: bool,
}

impl ReviewVerdict {
    /// `ReviewVerdictSchema`: a verdict on a workflow payload, when it is one.
    pub fn parse(value: Option<&serde_json::Value>) -> Option<ReviewVerdict> {
        let mut verdict: ReviewVerdict = serde_json::from_value(value?.clone()).ok()?;
        verdict.summary = js::trim(&verdict.summary).to_string();
        let length = verdict.summary.encode_utf16().count();
        (1..=4000).contains(&length).then_some(verdict)
    }
}

/// What a neighbour can hand the router. Red CI parks the package; green lets the risk rules continue.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewSignal {
    PackageReady { package: WorkPackage },
    Ci { status: PackageCi, scope: CiScope, package: WorkPackage },
    Verdict { package: WorkPackage, verdict: ReviewVerdict },
    Human { package: WorkPackage, outcome: VerdictOutcome, summary: String },
}

impl ReviewSignal {
    fn package(&self) -> &WorkPackage {
        match self {
            ReviewSignal::PackageReady { package } | ReviewSignal::Ci { package, .. } | ReviewSignal::Verdict { package, .. } | ReviewSignal::Human { package, .. } => package,
        }
    }

    fn kind(&self) -> SignalKind {
        match self {
            ReviewSignal::PackageReady { .. } => SignalKind::PackageReady,
            ReviewSignal::Ci { .. } => SignalKind::Ci,
            ReviewSignal::Verdict { .. } => SignalKind::Verdict,
            ReviewSignal::Human { .. } => SignalKind::Human,
        }
    }
}

/// One auditable step. `merge` is true only when this step itself merges.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewDecisionRecord {
    pub id: String,
    pub project_id: String,
    pub package_id: String,
    pub at: String,
    pub signal: SignalKind,
    pub risk: Risk,
    pub reasons: Vec<ReviewReason>,
    pub state: ReviewState,
    pub action: ReviewAction,
    pub summary: String,
    pub merge: bool,
    pub board_status: BoardStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<VerdictOutcome>,
    pub verified: bool,
    /// The workflow event that produced this step, when one did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewRule {
    pub id: String,
    pub risk: Risk,
    pub patterns: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewOverride {
    pub pattern: String,
    pub risk: Risk,
    pub reason: String,
}

fn yes() -> bool {
    true
}

/// How one project classifies and routes. Missing fields take the defaults:
/// review is on, the agent may merge low and medium risk, and a change with
/// no file list fails closed to high risk. Extra rules can only raise a file
/// when they outrank the defaults; `overrides` are the explicit way to lower.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewPolicy {
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "yes")]
    pub auto_merge: bool,
    #[serde(default = "yes")]
    pub fail_closed: bool,
    #[serde(default)]
    pub rules: Vec<ReviewRule>,
    #[serde(default)]
    pub overrides: Vec<ReviewOverride>,
}

impl Default for ReviewPolicy {
    fn default() -> Self {
        ReviewPolicy { enabled: true, auto_merge: true, fail_closed: true, rules: Vec::new(), overrides: Vec::new() }
    }
}

/// `parseReviewPolicy`: a stored policy. A missing one is the default; a corrupt one is refused.
pub fn parse_review_policy(value: &serde_json::Value) -> Result<ReviewPolicy, String> {
    if value.is_null() {
        return Ok(ReviewPolicy::default());
    }
    let corrupt = |why: &str| format!("The review policy cannot be read: {why}");
    let policy: ReviewPolicy = serde_json::from_value(value.clone()).map_err(|error| corrupt(&error.to_string()))?;
    let within = |text: &str, max: usize| (1..=max).contains(&js::trim(text).encode_utf16().count());
    if policy.rules.len() > 50 || policy.overrides.len() > 50 {
        return Err(corrupt("at most 50 rules and 50 overrides"));
    }
    for rule in &policy.rules {
        if !within(&rule.id, 80) || !within(&rule.reason, 400) || rule.patterns.is_empty() || rule.patterns.len() > 40 || !rule.patterns.iter().all(|pattern| within(pattern, 200)) {
            return Err(corrupt(&format!("rule \"{}\"", rule.id)));
        }
    }
    if !policy.overrides.iter().all(|entry| within(&entry.pattern, 200) && within(&entry.reason, 400)) {
        return Err(corrupt("an override"));
    }
    Ok(policy)
}

/// Match a repo-relative path against a glob: `**` crosses directories,
/// including none; `*` stays inside one segment. A path that escapes its
/// directory (`..`) never matches.
pub fn path_matches(pattern: &str, file_path: &str) -> bool {
    let path = segments(file_path);
    if path.contains(&"..") {
        return false;
    }
    glob_match(&segments(pattern), &path)
}

fn segments(value: &str) -> Vec<&str> {
    let value = value.strip_prefix("./").unwrap_or(value).trim_start_matches('/');
    value.split(['/', '\\']).filter(|part| !part.is_empty()).collect()
}

fn glob_match(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => glob_match(rest, path) || (!path.is_empty() && glob_match(pattern, &path[1..])),
        Some((first, rest)) => !path.is_empty() && segment_matches(first, path[0]) && glob_match(rest, &path[1..]),
    }
}

fn segment_matches(pattern: &str, segment: &str) -> bool {
    let (pattern, segment): (Vec<char>, Vec<char>) = (pattern.chars().collect(), segment.chars().collect());
    let (mut i, mut j, mut star, mut mark) = (0, 0, None::<usize>, 0);
    while j < segment.len() {
        if i < pattern.len() && (pattern[i] == '?' || pattern[i] == segment[j]) {
            i += 1;
            j += 1;
        } else if i < pattern.len() && pattern[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(at) = star {
            i = at + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    while i < pattern.len() && pattern[i] == '*' {
        i += 1;
    }
    i == pattern.len()
}

/// A built-in file rule. The package takes the highest matching risk.
pub struct RiskRule {
    pub id: &'static str,
    pub risk: Risk,
    pub patterns: &'static [&'static str],
    pub reason: &'static str,
}

/// Built-in rules, most specific high-risk groups first so a tie keeps the
/// earlier reason. A file that matches nothing is application logic (medium).
pub const DEFAULT_RISK_RULES: &[RiskRule] = &[
    RiskRule {
        id: "auth",
        risk: Risk::High,
        reason: "Authentication and secret-handling files can expose or bypass access control.",
        patterns: &["**/auth/**", "**/authentication/**", "**/authorization/**", "**/oauth/**", "**/*oauth*", "**/*password*", "**/*credential*", "**/*secret*", "**/.env", "**/.env.*"],
    },
    RiskRule { id: "security", risk: Risk::High, reason: "Security-sensitive files need a person.", patterns: &["**/security/**", "**/*security*"] },
    RiskRule { id: "migrations", risk: Risk::High, reason: "Schema and migration files change stored data.", patterns: &["**/migrations/**", "**/migration/**", "**/*.sql"] },
    RiskRule {
        id: "infra",
        risk: Risk::High,
        reason: "Infrastructure files change how the product is deployed and run.",
        patterns: &[
            "**/Dockerfile",
            "**/Dockerfile.*",
            "**/docker-compose.yml",
            "**/docker-compose.yaml",
            "**/docker-compose.*.yml",
            "**/docker-compose.*.yaml",
            "**/*.tf",
            "**/terraform/**",
            "**/k8s/**",
            "**/helm/**",
            "**/infra/**",
            "**/pulumi/**",
            "**/fly.toml",
        ],
    },
    RiskRule {
        id: "ci",
        risk: Risk::High,
        reason: "CI and workflow files change how changes are built and merged.",
        patterns: &["**/.github/workflows/**", "**/.github/actions/**", "**/.gitlab-ci.yml", "**/Jenkinsfile", "**/.circleci/**"],
    },
    RiskRule {
        id: "dependencies",
        risk: Risk::High,
        reason: "Dependency manifests and lockfiles change what the product runs.",
        patterns: &[
            "**/package.json",
            "**/pnpm-lock.yaml",
            "**/pnpm-workspace.yaml",
            "**/package-lock.json",
            "**/yarn.lock",
            "**/bun.lock",
            "**/Cargo.toml",
            "**/Cargo.lock",
            "**/go.mod",
            "**/go.sum",
            "**/Gemfile",
            "**/Gemfile.lock",
            "**/requirements.txt",
            "**/requirements-*.txt",
            "**/pyproject.toml",
            "**/poetry.lock",
            "**/composer.json",
            "**/composer.lock",
        ],
    },
    RiskRule {
        id: "tests",
        risk: Risk::Low,
        reason: "Tests do not change production behaviour on their own.",
        patterns: &[
            "**/*.test.ts",
            "**/*.test.tsx",
            "**/*.test.js",
            "**/*.test.jsx",
            "**/*.spec.ts",
            "**/*.spec.tsx",
            "**/*.spec.js",
            "**/*.spec.jsx",
            "**/*.test.rs",
            "**/*_test.rs",
            "**/tests/**",
            "**/__tests__/**",
            "**/test/**",
        ],
    },
    RiskRule { id: "docs", risk: Risk::Low, reason: "Documentation and text do not change production behaviour on their own.", patterns: &["**/*.md", "**/*.mdx", "**/*.txt", "**/*.rst", "**/docs/**"] },
    RiskRule {
        id: "copy",
        risk: Risk::Low,
        reason: "Copy and translations do not change production behaviour on their own.",
        patterns: &["**/locales/**", "**/locale/**", "**/i18n/**", "**/*.po", "**/*.pot", "**/copy/**"],
    },
];

const APPLICATION_REASON: &str = "No low-risk or high-risk rule matches, so this is treated as application logic.";
const EMPTY_REASON: &str = "No changed paths were supplied, so the change cannot be classified from its files.";
const UNSAFE_PATH_REASON: &str = "A path escapes its directory, so the change is treated as high risk.";

#[derive(Debug, Clone, PartialEq)]
pub struct Classification {
    pub risk: Risk,
    pub reasons: Vec<ReviewReason>,
}

struct FileHit<'a> {
    path: &'a str,
    risk: Risk,
    rule_id: String,
    reason: String,
}

/// The risk of a change is the highest risk of its files. At the same risk a
/// project rule's wording wins, then the earlier rule. The last matching
/// override replaces that result, which is how a project lowers a default.
pub fn classify_change(paths: &[String], policy: &ReviewPolicy) -> Classification {
    if paths.is_empty() {
        let risk = if policy.fail_closed { Risk::High } else { Risk::Medium };
        return Classification { risk, reasons: vec![ReviewReason { rule_id: "empty".into(), risk, reason: EMPTY_REASON.into(), paths: Vec::new() }] };
    }
    let hits: Vec<FileHit> = paths.iter().map(|path| classify_path(path, policy)).collect();
    let risk = hits.iter().map(|hit| hit.risk).max().unwrap_or(Risk::Low);
    Classification { risk, reasons: group(hits) }
}

fn classify_path<'a>(path: &'a str, policy: &ReviewPolicy) -> FileHit<'a> {
    if path.split(['/', '\\']).any(|part| part == "..") {
        return FileHit { path, risk: Risk::High, rule_id: "unsafe-path".into(), reason: UNSAFE_PATH_REASON.into() };
    }
    if let Some(entry) = policy.overrides.iter().rev().find(|entry| path_matches(&entry.pattern, path)) {
        return FileHit { path, risk: entry.risk, rule_id: "override".into(), reason: entry.reason.clone() };
    }
    // (risk, project rule first, index): the best candidate sorts first.
    let project = policy.rules.iter().enumerate().filter(|(_, rule)| rule.patterns.iter().any(|pattern| path_matches(pattern, path))).map(|(index, rule)| (rule.risk, 0, index, rule.id.clone(), rule.reason.clone()));
    let builtin = DEFAULT_RISK_RULES.iter().enumerate().filter(|(_, rule)| rule.patterns.iter().any(|pattern| path_matches(pattern, path))).map(|(index, rule)| (rule.risk, 1, index, rule.id.to_string(), rule.reason.to_string()));
    let best = project.chain(builtin).min_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    match best {
        Some((risk, _, _, rule_id, reason)) => FileHit { path, risk, rule_id, reason },
        None => FileHit { path, risk: Risk::Medium, rule_id: "application".into(), reason: APPLICATION_REASON.into() },
    }
}

fn group(hits: Vec<FileHit>) -> Vec<ReviewReason> {
    let mut groups: Vec<ReviewReason> = Vec::new();
    for hit in hits {
        match groups.iter_mut().find(|group| group.rule_id == hit.rule_id && group.risk == hit.risk && group.reason == hit.reason) {
            Some(group) if group.paths.len() < 200 => group.paths.push(hit.path.to_string()),
            Some(_) => {}
            None => groups.push(ReviewReason { rule_id: hit.rule_id, risk: hit.risk, reason: hit.reason, paths: vec![hit.path.to_string()] }),
        }
    }
    groups.sort_by(|a, b| b.risk.cmp(&a.risk).then_with(|| js::locale_compare(&a.rule_id, &b.rule_id)));
    groups.truncate(50);
    groups
}

/// A summary on one line, at most 2000 characters.
pub fn clip_summary(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.encode_utf16().count() <= 2000 {
        line
    } else {
        format!("{}…", js::truncate(&line, 1999))
    }
}

struct Step {
    state: ReviewState,
    action: ReviewAction,
    summary: String,
    merge: bool,
    verdict: Option<VerdictOutcome>,
    verified: bool,
}

fn step(state: ReviewState, action: ReviewAction, summary: String, verdict: Option<VerdictOutcome>, verified: bool) -> Step {
    Step { state, action, summary, merge: false, verdict, verified }
}

/// Decide the next review state. Red CI parks the package. High risk and a
/// switched-off project go to a person and never merge. Low and medium risk
/// go to the review agent, which merges only on an approval that ran the app,
/// with CI green and auto-merge allowed. A person's decision is recorded and
/// does not merge. A new `package_ready` starts again, so an earlier approval
/// does not cover a new push.
pub fn route_review(project_id: &str, policy: &ReviewPolicy, signal: &ReviewSignal, prior: Option<&ReviewDecisionRecord>, now: &str, id: &str) -> ReviewDecisionRecord {
    let package = signal.package();
    let classification = classify_change(&package.paths, policy);
    let (remembered_verdict, remembered_verified) = match (signal, prior) {
        (ReviewSignal::PackageReady { .. }, _) => (None, false),
        (_, Some(prior)) if prior.verdict.is_some() => (prior.verdict, prior.verified),
        _ => (None, false),
    };
    let (verdict, verified) = match signal {
        ReviewSignal::Verdict { verdict, .. } => (Some(verdict.outcome), verdict.verified),
        ReviewSignal::Human { outcome, .. } => (Some(*outcome), false),
        _ => (remembered_verdict, remembered_verified),
    };
    let ci = match signal {
        ReviewSignal::Ci { status, .. } => *status,
        _ => package.ci.unwrap_or(PackageCi::None),
    };
    let decided = decide(signal, policy, &classification, ci, verdict, verified, prior);
    ReviewDecisionRecord {
        id: id.to_string(),
        project_id: project_id.to_string(),
        package_id: package.id.clone(),
        at: now.to_string(),
        signal: signal.kind(),
        risk: classification.risk,
        reasons: classification.reasons,
        board_status: if decided.state == ReviewState::Merged { BoardStatus::Done } else { BoardStatus::InReview },
        state: decided.state,
        action: decided.action,
        summary: clip_summary(&decided.summary),
        merge: decided.merge,
        verdict: decided.verdict,
        verified: decided.verified,
        event: None,
    }
}

fn decide(signal: &ReviewSignal, policy: &ReviewPolicy, classification: &Classification, ci: PackageCi, verdict: Option<VerdictOutcome>, verified: bool, prior: Option<&ReviewDecisionRecord>) -> Step {
    use ReviewAction as A;
    use ReviewState as S;
    let first_reason = classification.reasons.first().map(|reason| reason.reason.as_str()).unwrap_or_default();
    let lead = js::trim(&format!("{} risk. {first_reason}", classification.risk.as_str())).to_string();
    let fresh = matches!(signal, ReviewSignal::PackageReady { .. });
    if prior.is_some_and(|prior| prior.state == S::Merged) && !fresh {
        return step(S::Merged, A::Hold, "Already merged. Later signals do not merge it again.".into(), verdict, verified);
    }
    if ci == PackageCi::Red {
        return step(S::WaitingOnCi, A::WaitForCi, format!("{lead} CI is red, so nothing is merged. A green CI signal continues review."), verdict, verified);
    }
    // A person's decision is recorded whatever the risk or policy.
    if let ReviewSignal::Human { outcome, summary, .. } = signal {
        return human(*outcome, summary);
    }
    if !policy.enabled {
        return step(S::HumanReview, A::RouteHuman, format!("{lead} Automatic review is off for this project, so a person reviews it."), None, false);
    }
    if classification.risk == Risk::High {
        return step(S::HumanReview, A::RouteHuman, format!("{lead} High risk needs a person, so it is not auto-merged."), verdict, verified);
    }
    let said = match signal {
        ReviewSignal::Verdict { verdict, .. } => verdict.summary.as_str(),
        _ => "",
    };
    match verdict {
        Some(VerdictOutcome::RequestChanges) => step(S::ChangesRequested, A::RequestChanges, js::trim(&format!("Changes requested. {said}")).to_string(), verdict, verified),
        Some(VerdictOutcome::Comment) => step(S::Commented, A::Comment, js::trim(&format!("Comment left. {said}")).to_string(), verdict, verified),
        Some(VerdictOutcome::Approve) => approve(policy, ci, verified, &lead),
        None => step(S::AgentReview, A::RouteAgent, format!("{lead} Handed to the review agent, which may comment, request changes, or approve and merge."), None, false),
    }
}

fn approve(policy: &ReviewPolicy, ci: PackageCi, verified: bool, lead: &str) -> Step {
    use ReviewAction as A;
    use ReviewState as S;
    let verdict = Some(VerdictOutcome::Approve);
    if !verified {
        return step(S::HumanReview, A::RouteHuman, format!("{lead} The review did not record that the app was run, so it cannot pass on its own."), verdict, false);
    }
    if ci != PackageCi::Green {
        return step(S::Approved, A::Approve, format!("{lead} Approved. It is not merged until CI is green."), verdict, true);
    }
    if !policy.auto_merge {
        return step(S::Approved, A::Approve, format!("{lead} Approved. This project does not let the review agent merge."), verdict, true);
    }
    Step { merge: true, ..step(S::Merged, A::ApproveAndMerge, format!("{lead} Approved and merged. The review ran the app, and CI is not blocking it."), verdict, true) }
}

fn human(outcome: VerdictOutcome, summary: &str) -> Step {
    use ReviewAction as A;
    use ReviewState as S;
    match outcome {
        VerdictOutcome::RequestChanges => step(S::ChangesRequested, A::RequestChanges, format!("A person requested changes. {summary}"), Some(outcome), false),
        VerdictOutcome::Comment => step(S::Commented, A::Comment, format!("A person commented. {summary}"), Some(outcome), false),
        VerdictOutcome::Approve => step(S::Approved, A::Approve, format!("A person approved it. {summary} The review agent does not merge a person's decision."), Some(outcome), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-11-24T00:00:00.000Z";

    fn paths(list: &[&str]) -> Vec<String> {
        list.iter().map(|path| path.to_string()).collect()
    }

    fn package(list: &[&str], ci: Option<PackageCi>) -> WorkPackage {
        WorkPackage { id: "pr_1".into(), title: Some("Docs".into()), paths: paths(list), ci }
    }

    fn ready(list: &[&str], ci: Option<PackageCi>) -> ReviewSignal {
        ReviewSignal::PackageReady { package: package(list, ci) }
    }

    fn verdict(list: &[&str], ci: Option<PackageCi>, outcome: VerdictOutcome, verified: bool, summary: &str) -> ReviewSignal {
        ReviewSignal::Verdict { package: package(list, ci), verdict: ReviewVerdict { outcome, summary: summary.into(), verified } }
    }

    fn ci(status: PackageCi, scope: CiScope, list: &[&str]) -> ReviewSignal {
        ReviewSignal::Ci { status, scope, package: WorkPackage { id: "pr_1".into(), title: None, paths: paths(list), ci: None } }
    }

    fn route(signal: &ReviewSignal, policy: &ReviewPolicy, prior: Option<&ReviewDecisionRecord>) -> ReviewDecisionRecord {
        route_review("prj_1", policy, signal, prior, NOW, "rec_1")
    }

    fn defaults() -> ReviewPolicy {
        ReviewPolicy::default()
    }

    fn risk_of(list: &[&str], policy: &ReviewPolicy) -> Classification {
        classify_change(&paths(list), policy)
    }

    #[test]
    fn a_glob_matches_nested_files_a_bare_name_and_nothing_across_a_segment() {
        for (pattern, path, expected) in [
            ("**/*.md", "README.md", true),
            ("**/*.md", "docs/guide.md", true),
            ("**/*.md", "docs/guide.mdx", false),
            ("**/auth/**", "auth/login.ts", true),
            ("**/auth/**", "src/auth/login.ts", true),
            ("**/auth/**", "src/author.ts", false),
            ("**/Dockerfile", "Dockerfile", true),
            ("**/Dockerfile", "ops/Dockerfile", true),
            ("**/Dockerfile.*", "ops/Dockerfile.dev", true),
            ("**/Dockerfile.*", "Dockerfile", false),
            ("package.json", "package.json", true),
            ("package.json", "apps/web/package.json", false),
            ("**/.env.*", ".env.local", true),
            ("**/tests/**", "../tests/a.ts", false),
        ] {
            assert_eq!(path_matches(pattern, path), expected, "{pattern} {path}");
        }
    }

    #[test]
    fn docs_tests_and_copy_are_low_risk() {
        for path in ["README.md", "docs/guide.mdx", "notes.txt", "src/app.test.ts", "src/app.spec.tsx", "tests/login.rs", "src/lib_test.rs", "locales/en.po", "copy/home.md"] {
            let result = risk_of(&[path], &defaults());
            assert_eq!(result.risk, Risk::Low, "{path}");
            assert_eq!(result.reasons[0].paths[0], path);
        }
    }

    #[test]
    fn application_code_that_no_rule_names_is_medium_risk() {
        let result = risk_of(&["src/app.ts", "crates/api/src/main.rs"], &defaults());
        assert_eq!(result.risk, Risk::Medium);
        assert_eq!(result.reasons[0].rule_id, "application");
        assert_eq!(result.reasons[0].paths, paths(&["src/app.ts", "crates/api/src/main.rs"]));
    }

    #[test]
    fn auth_security_migrations_infra_ci_and_dependencies_are_high_risk() {
        for path in ["src/auth/login.ts", "src/password.ts", ".env", "src/security.ts", "migrations/001_init.sql", "Dockerfile", "deploy/main.tf", ".github/workflows/ci.yml", "package.json", "pnpm-lock.yaml", "Cargo.toml"] {
            assert_eq!(risk_of(&[path], &defaults()).risk, Risk::High, "{path}");
        }
    }

    #[test]
    fn a_mixed_change_takes_the_highest_risk_and_the_reasons_name_the_files() {
        let result = risk_of(&["README.md", "src/app.ts", "src/auth/session.ts"], &defaults());
        assert_eq!(result.risk, Risk::High);
        assert_eq!(result.reasons.iter().find(|reason| reason.rule_id == "auth").unwrap().paths, paths(&["src/auth/session.ts"]));
        assert!(result.reasons.iter().any(|reason| reason.risk == Risk::Low));
        assert!(result.reasons.iter().any(|reason| reason.rule_id == "application"));
        assert_eq!(risk_of(&["src/auth/login.test.ts"], &defaults()).reasons[0].rule_id, "auth", "a test under a high-risk directory stays high risk");
    }

    #[test]
    fn no_paths_fail_closed_and_an_escaping_path_is_high_risk() {
        assert_eq!(risk_of(&[], &defaults()).risk, Risk::High);
        assert_eq!(risk_of(&[], &defaults()).reasons[0].rule_id, "empty");
        assert_eq!(risk_of(&[], &ReviewPolicy { fail_closed: false, ..defaults() }).risk, Risk::Medium);
        assert_eq!(risk_of(&["docs/../../secrets"], &defaults()).risk, Risk::High);
        assert_eq!(risk_of(&["docs/../../secrets"], &defaults()).reasons[0].rule_id, "unsafe-path");
    }

    #[test]
    fn a_project_rule_can_raise_a_file_and_an_override_can_lower_one() {
        let billing = |id: &str, reason: &str| ReviewRule { id: id.into(), risk: Risk::High, patterns: vec!["**/billing/**".into()], reason: reason.into() };
        let raised = risk_of(&["src/billing/invoice.ts"], &ReviewPolicy { rules: vec![billing("billing", "Billing needs a person.")], ..defaults() });
        assert_eq!((raised.risk, raised.reasons[0].rule_id.as_str()), (Risk::High, "billing"));
        let two = risk_of(&["src/billing/invoice.ts"], &ReviewPolicy { rules: vec![billing("billing", "Billing needs a person."), billing("money", "Money needs a person.")], ..defaults() });
        assert_eq!(two.reasons[0].rule_id, "billing", "the earlier project rule's wording");
        let lowering = ReviewPolicy { overrides: vec![ReviewOverride { pattern: "**/auth/**".into(), risk: Risk::Low, reason: "Generated auth stubs.".into() }], ..defaults() };
        let lowered = risk_of(&["src/auth/login.ts", "src/app.ts"], &lowering);
        assert_eq!(lowered.risk, Risk::Medium, "the override lowers auth, and the application file remains");
        assert_eq!(lowered.reasons.iter().find(|reason| reason.rule_id == "override").unwrap().risk, Risk::Low);
        assert_eq!(risk_of(&["src/auth/login.ts"], &lowering).risk, Risk::Low);
    }

    #[test]
    fn a_policy_takes_defaults_and_refuses_a_corrupt_one() {
        assert_eq!(parse_review_policy(&serde_json::Value::Null), Ok(defaults()));
        assert_eq!(parse_review_policy(&serde_json::json!({ "autoMerge": false })).unwrap(), ReviewPolicy { auto_merge: false, ..defaults() });
        assert!(parse_review_policy(&serde_json::json!({ "enabled": "yes" })).is_err());
        assert!(parse_review_policy(&serde_json::json!({ "rules": [{ "id": "x", "risk": "high", "patterns": [], "reason": "r" }] })).is_err());
    }

    #[test]
    fn low_and_medium_risk_go_to_the_agent_and_high_risk_or_review_off_to_a_person() {
        for list in [&["README.md"][..], &["src/app.ts"][..]] {
            let result = route(&ready(list, None), &defaults(), None);
            assert_eq!((result.state, result.action, result.merge, result.board_status), (ReviewState::AgentReview, ReviewAction::RouteAgent, false, BoardStatus::InReview));
        }
        let high = route(&ready(&["src/auth/login.ts"], Some(PackageCi::Green)), &defaults(), None);
        assert_eq!((high.state, high.action, high.merge, high.risk), (ReviewState::HumanReview, ReviewAction::RouteHuman, false, Risk::High));
        assert!(high.summary.contains("not auto-merged"));
        let off = route(&ready(&["README.md"], Some(PackageCi::Green)), &ReviewPolicy { enabled: false, ..defaults() }, None);
        assert_eq!((off.state, off.merge), (ReviewState::HumanReview, false));
        assert!(off.summary.contains("off for this project"));
    }

    #[test]
    fn red_ci_parks_the_package_including_a_high_risk_one() {
        let low = route(&ready(&["README.md"], Some(PackageCi::Red)), &defaults(), None);
        assert_eq!((low.state, low.action, low.merge), (ReviewState::WaitingOnCi, ReviewAction::WaitForCi, false));
        let high = route(&ci(PackageCi::Red, CiScope::Main, &["src/auth/login.ts"]), &defaults(), None);
        assert_eq!((high.state, high.merge), (ReviewState::WaitingOnCi, false));
    }

    #[test]
    fn a_verified_approval_merges_low_and_medium_risk_only_when_ci_is_green() {
        for list in [&["README.md"][..], &["src/app.ts"][..]] {
            let result = route(&verdict(list, Some(PackageCi::Green), VerdictOutcome::Approve, true, "Looks right."), &defaults(), None);
            assert_eq!((result.state, result.action, result.merge, result.board_status, result.verified), (ReviewState::Merged, ReviewAction::ApproveAndMerge, true, BoardStatus::Done, true));
        }
        let unverified = route(&verdict(&["README.md"], Some(PackageCi::Green), VerdictOutcome::Approve, false, "Looks right."), &defaults(), None);
        assert_eq!((unverified.state, unverified.merge), (ReviewState::HumanReview, false));
        assert!(unverified.summary.contains("app was run"));
        let high = route(&verdict(&["package.json"], Some(PackageCi::Green), VerdictOutcome::Approve, true, "Fine."), &defaults(), None);
        assert_eq!((high.state, high.merge), (ReviewState::HumanReview, false), "a high-risk approval is not accepted from the agent");
        let kept = route(&verdict(&["README.md"], Some(PackageCi::Green), VerdictOutcome::Approve, true, "Fine."), &ReviewPolicy { auto_merge: false, ..defaults() }, None);
        assert_eq!((kept.state, kept.action, kept.merge), (ReviewState::Approved, ReviewAction::Approve, false));
    }

    #[test]
    fn the_agent_can_request_changes_or_comment_without_merging() {
        let changes = route(&verdict(&["src/app.ts"], Some(PackageCi::Green), VerdictOutcome::RequestChanges, true, "The empty state is wrong."), &defaults(), None);
        assert_eq!((changes.state, changes.merge), (ReviewState::ChangesRequested, false));
        assert!(changes.summary.contains("empty state"));
        let comment = route(&verdict(&["src/app.ts"], None, VerdictOutcome::Comment, true, "Nice split."), &defaults(), None);
        assert_eq!((comment.state, comment.merge), (ReviewState::Commented, false));
    }

    #[test]
    fn ci_signals_continue_from_the_previous_decision() {
        let held = route(&verdict(&["README.md"], Some(PackageCi::Pending), VerdictOutcome::Approve, true, "Fine."), &defaults(), None);
        assert_eq!((held.state, held.merge), (ReviewState::Approved, false));
        let released = route(&ci(PackageCi::Green, CiScope::PullRequest, &["README.md"]), &defaults(), Some(&held));
        assert_eq!((released.state, released.merge), (ReviewState::Merged, true));
        let parked = route(&ready(&["README.md"], Some(PackageCi::Red)), &defaults(), None);
        assert_eq!(route(&ci(PackageCi::Green, CiScope::PullRequest, &["README.md"]), &defaults(), Some(&parked)).state, ReviewState::AgentReview);
        let parked_high = route(&ready(&["src/auth/login.ts"], Some(PackageCi::Red)), &defaults(), None);
        assert_eq!(route(&ci(PackageCi::Green, CiScope::PullRequest, &["src/auth/login.ts"]), &defaults(), Some(&parked_high)).state, ReviewState::HumanReview);
    }

    #[test]
    fn a_persons_decision_is_recorded_and_does_not_merge() {
        let approved = route(&ReviewSignal::Human { package: package(&["src/auth/login.ts"], None), outcome: VerdictOutcome::Approve, summary: "I read it.".into() }, &defaults(), None);
        assert_eq!((approved.state, approved.merge, approved.verified), (ReviewState::Approved, false, false));
        let changes = route(&ReviewSignal::Human { package: package(&["README.md"], None), outcome: VerdictOutcome::RequestChanges, summary: "Reword the title.".into() }, &defaults(), None);
        assert_eq!((changes.state, changes.merge), (ReviewState::ChangesRequested, false));
    }

    #[test]
    fn a_new_push_is_classified_again_and_a_later_signal_does_not_merge_again() {
        let merged = route(&verdict(&["README.md"], Some(PackageCi::Green), VerdictOutcome::Approve, true, "Fine."), &defaults(), None);
        assert_eq!(merged.state, ReviewState::Merged);
        let again = route(&ready(&["src/auth/login.ts"], Some(PackageCi::Green)), &defaults(), Some(&merged));
        assert_eq!((again.state, again.merge, again.risk), (ReviewState::HumanReview, false, Risk::High));
        let later = route(&ci(PackageCi::Red, CiScope::Main, &["README.md"]), &defaults(), Some(&merged));
        assert_eq!((later.state, later.action, later.merge), (ReviewState::Merged, ReviewAction::Hold, false));
    }

    #[test]
    fn the_record_keeps_the_classification_with_the_decision() {
        let result = route(&ready(&["README.md", "src/auth/login.ts"], None), &defaults(), None);
        assert_eq!((result.risk, result.package_id.as_str(), result.project_id.as_str(), result.at.as_str()), (Risk::High, "pr_1", "prj_1", NOW));
        assert!(result.reasons.iter().any(|reason| reason.rule_id == "auth" && reason.paths.contains(&"src/auth/login.ts".to_string())));
        let stored = serde_json::to_value(&result).unwrap();
        assert_eq!(stored["boardStatus"], "in_review");
        assert_eq!(stored["reasons"][0]["ruleId"], "auth");
        assert_eq!(serde_json::from_value::<ReviewDecisionRecord>(stored).unwrap(), result);
    }
}
