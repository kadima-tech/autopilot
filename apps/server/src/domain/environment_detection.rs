//! Finding a repository's environments and release flow from what CI and the
//! forge already record. Port of `environment-detection.ts` and the signal
//! types of `providers/deployments.ts`. Pure: signals in, findings out. Each
//! finding names its evidence and a confidence, and a signal that is absent
//! is never guessed. Workflow files are read line by line on purpose: no YAML
//! dependency, and the same reading as before.

use std::sync::LazyLock;

use autopilot_contracts::environments::{EnvironmentConfidence, EnvironmentKind, EnvironmentReadFrom, EnvironmentReleaseFlow};
use autopilot_contracts::js;
use indexmap::IndexSet;
use regex::Regex;
use serde::Deserialize;

/// One deployment of a commit to a named environment, as the forge recorded it (`DeploymentRecord`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeploymentRecord {
    pub environment: String,
    pub sha: String,
    #[serde(rename = "ref")]
    pub git_ref: String,
    /// `success`, `failure`, `pending` or `inactive`.
    pub state: String,
    pub created_at: String,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RepoWorkflowFile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RepoTag {
    pub name: String,
    pub sha: String,
    pub date: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct RepoRelease {
    pub tag: String,
}

/// Everything detection looks at for one repository (`DeploymentSignals`). Missing signals are empty.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeploymentSignals {
    pub default_branch: String,
    pub branches: Vec<String>,
    pub environments: Vec<String>,
    /// Newest first.
    pub deployments: Vec<DeploymentRecord>,
    pub workflows: Vec<RepoWorkflowFile>,
    /// Newest first.
    pub tags: Vec<RepoTag>,
    pub releases: Vec<RepoRelease>,
    pub config_files: Vec<String>,
}

/// `HOSTING_CONFIG_FILES`: hosting and deploy config a repository's root can carry, by file name.
pub fn hosting_for(file: &str) -> Option<&'static str> {
    Some(match file {
        "vercel.json" => "Vercel",
        "netlify.toml" => "Netlify",
        "fly.toml" => "Fly.io",
        "firebase.json" => "Firebase Hosting",
        "render.yaml" => "Render",
        "railway.json" | "railway.toml" => "Railway",
        "wrangler.toml" => "Cloudflare Workers",
        "app.yaml" => "Google App Engine",
        "serverless.yml" => "Serverless Framework",
        "Procfile" => "Heroku",
        "amplify.yml" => "AWS Amplify",
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct DetectedEnvironment {
    pub name: String,
    pub kind: EnvironmentKind,
    pub url: Option<String>,
    pub flow: EnvironmentReleaseFlow,
    pub confidence: EnvironmentConfidence,
    pub source: String,
    pub evidence: Vec<String>,
}

struct Candidate {
    kind: EnvironmentKind,
    /// Higher wins as the primary reading of the environment.
    priority: u32,
    source: String,
    evidence: String,
    flow: EnvironmentReleaseFlow,
    url: Option<String>,
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("a valid pattern")
}

static PRODUCTION_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(prod(uction)?|live|release)$"));
static STAGING_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)^(stag(e|ing)|pre-?prod(uction)?|qa|uat|test(ing)?)$"));
static PREVIEW_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?iR)^(preview|review|pr-?\d*|dev(elopment)?)([\s/_-].*)?$"));
static PRODUCTION_WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(^|[^a-z])(prod(uction)?|live)([^a-z]|$)"));
static STAGING_WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(^|[^a-z])(stag(e|ing)|uat)([^a-z]|$)"));
static SEMVER_TAG: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?R)^v?\d+\.\d+(\.\d+)?([-+].*)?$"));
static DEPLOY_WORDS: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)deploy|release|publish|ship|production|(?-u:\b)prod(?-u:\b)|rollout"));
static DEPLOY_STEPS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)vercel|flyctl|fly\s+deploy|firebase|netlify|wrangler|aws-actions|azure/(webapps|functions)|google-github-actions/(deploy|release)|kubectl|helm\s|docker/build-push-action|serverless\s+deploy|railway|heroku|appleboy/ssh|rsync|cap\s+production",
    )
});
const DEFAULT_BRANCHES: &[&str] = &["main", "master"];

/// `environmentKindForName`: the kind a forge environment name stands for, or `None` for an unrecognised one.
pub fn environment_kind_for_name(name: &str) -> Option<EnvironmentKind> {
    let trimmed = js::trim(name);
    if PRODUCTION_NAME.is_match(trimmed) {
        Some(EnvironmentKind::Production)
    } else if STAGING_NAME.is_match(trimmed) {
        Some(EnvironmentKind::Staging)
    } else if PREVIEW_NAME.is_match(trimmed) {
        Some(EnvironmentKind::Preview)
    } else if PRODUCTION_WORD.is_match(trimmed) {
        Some(EnvironmentKind::Production)
    } else if STAGING_WORD.is_match(trimmed) {
        Some(EnvironmentKind::Staging)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowReading {
    pub path: String,
    /// The workflow's display name, else its file name.
    pub name: String,
    pub deploys: bool,
    /// Environments named by `environment:` on a job.
    pub environments: Vec<String>,
    pub push_branches: Vec<String>,
    pub push_tags: Vec<String>,
    pub on_release: bool,
    pub manual: bool,
}

fn unquote(value: &str) -> String {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?R)\s+#.*$"));
    static QUOTES: LazyLock<Regex> = LazyLock::new(|| pattern(r#"^['"]|['"]$"#));
    let without_comment = COMMENT.replace(js::trim(value), "");
    js::trim(&QUOTES.replace_all(&without_comment, "")).to_string()
}

/// `line.search(/\S/)`: where the first non-whitespace character is, if any.
fn indent_of(line: &str) -> Option<usize> {
    line.chars().position(|ch| !js::is_whitespace(ch))
}

fn split_list(text: &str) -> Vec<String> {
    text.split(',').map(unquote).filter(|item| !item.is_empty()).collect()
}

/// List items under a YAML key, in either flow (`[a, b]`) or block (`- a`) form.
fn list_under(lines: &[&str], from: usize) -> Vec<String> {
    static INLINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?R)\[(.*)\]"));
    static ITEM: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?R)^\s*-\s*(.+)$"));
    let head = lines.get(from).copied().unwrap_or_default();
    if let Some(inline) = INLINE.captures(head) {
        return split_list(&inline[1]);
    }
    let indent = indent_of(head);
    let mut items = Vec::new();
    for line in lines.iter().skip(from + 1) {
        let trimmed = js::trim(line);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if indent_of(line) < indent {
            break;
        }
        let Some(item) = ITEM.captures(line) else { break };
        items.push(unquote(&item[1]));
    }
    items.into_iter().filter(|item| !item.is_empty()).collect()
}

/// `readWorkflow`: what a GitHub Actions workflow file says about how and when it deploys.
pub fn read_workflow(file: &RepoWorkflowFile) -> WorkflowReading {
    static NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?mR)^name:\s*(.+)$"));
    static PUSH: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*push\s*:"));
    static BRACES: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?R)\{(.*)\}"));
    static INLINE_BRANCHES: LazyLock<Regex> = LazyLock::new(|| pattern(r"branches\s*:\s*\[([^\]]*)\]"));
    static BRANCHES: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*branches\s*:"));
    static TAGS: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*tags\s*:"));
    static RELEASE: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*release\s*:"));
    static DISPATCH: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*workflow_dispatch\s*:?"));
    static ENVIRONMENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?R)^\s*environment\s*:\s*(.*)$"));
    static NESTED_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?R)^\s*name\s*:\s*(.+)$"));
    static INLINE_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\s*environment\s*:\s*\{[^}]*name\s*:\s*([^,}]+)"));

    let normalized = file.content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let base = file.path.rsplit('/').next().unwrap_or(&file.path).to_string();
    let name = NAME.captures(&file.content).map(|found| unquote(&found[1])).filter(|name| !name.is_empty()).unwrap_or_else(|| base.clone());
    let mut environments: IndexSet<String> = IndexSet::new();
    let (mut push_branches, mut push_tags) = (Vec::new(), Vec::new());
    let (mut on_release, mut manual, mut in_push, mut push_indent) = (false, false, false, 0);
    for (ix, line) in lines.iter().enumerate() {
        let Some(indent) = indent_of(line) else { continue };
        if js::trim(line).starts_with('#') {
            continue;
        }
        if PUSH.is_match(line) {
            in_push = true;
            push_indent = indent;
            if let Some(inline) = BRACES.captures(line) {
                if let Some(branches) = INLINE_BRANCHES.captures(&inline[1]) {
                    push_branches.extend(split_list(&branches[1]));
                }
            }
            continue;
        }
        if in_push && indent <= push_indent {
            in_push = false;
        }
        if in_push {
            if BRANCHES.is_match(line) {
                push_branches.extend(list_under(&lines, ix));
            }
            if TAGS.is_match(line) {
                push_tags.extend(list_under(&lines, ix));
            }
        }
        if RELEASE.is_match(line) {
            on_release = true;
        }
        if DISPATCH.is_match(line) {
            manual = true;
        }
        if let Some(env) = ENVIRONMENT.captures(line) {
            let value = unquote(&env[1]);
            if !value.is_empty() && !value.starts_with("${{") && !value.starts_with('{') {
                environments.insert(value.clone());
            }
            if value.is_empty() {
                let next = lines.get(ix + 1).copied().unwrap_or_default();
                let nested = NESTED_NAME.captures(next).map(|found| unquote(&found[1])).unwrap_or_default();
                if !nested.is_empty() && !nested.starts_with("${{") {
                    environments.insert(nested);
                }
            }
        }
        if let Some(inline) = INLINE_NAME.captures(line) {
            environments.insert(unquote(&inline[1]));
        }
    }
    let deploys = DEPLOY_WORDS.is_match(&base) || DEPLOY_WORDS.is_match(&name) || !environments.is_empty() || DEPLOY_STEPS.is_match(&file.content);
    WorkflowReading {
        path: file.path.clone(),
        name,
        deploys,
        environments: environments.into_iter().collect(),
        push_branches,
        push_tags,
        on_release,
        manual,
    }
}

fn flow(read_from: EnvironmentReadFrom, branch: Option<String>, tag: Option<String>, workflow: Option<String>, deployment: Option<String>) -> EnvironmentReleaseFlow {
    EnvironmentReleaseFlow { read_from, branch, tag, workflow, deployment }
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn rank(confidence: EnvironmentConfidence) -> usize {
    match confidence {
        EnvironmentConfidence::Low => 0,
        EnvironmentConfidence::Medium => 1,
        EnvironmentConfidence::High => 2,
    }
}

const BY_RANK: [EnvironmentConfidence; 3] = [EnvironmentConfidence::Low, EnvironmentConfidence::Medium, EnvironmentConfidence::High];

/// `detectEnvironments`: the production, staging and preview environments a
/// repository's signals support, most reliable reading first. At most one
/// finding per kind: the strongest signal is the primary and the others are
/// kept as its evidence.
pub fn detect_environments(signals: &DeploymentSignals) -> Vec<DetectedEnvironment> {
    let mut candidates: Vec<Candidate> = Vec::new();
    let workflows: Vec<WorkflowReading> = signals.workflows.iter().map(read_workflow).filter(|reading| reading.deploys).collect();
    let default_branch = if signals.default_branch.is_empty() { "main".to_string() } else { signals.default_branch.clone() };
    let workflow_for = |environment: &str| {
        workflows.iter().find(|reading| reading.environments.iter().any(|name| name.to_lowercase() == environment.to_lowercase()))
    };

    // 1. The forge's own deployment environments and records.
    let mut named: IndexSet<&str> = signals.environments.iter().map(String::as_str).collect();
    named.extend(signals.deployments.iter().map(|deployment| deployment.environment.as_str()));
    for environment in named {
        let Some(kind) = environment_kind_for_name(environment) else { continue };
        let records: Vec<&DeploymentRecord> = signals.deployments.iter().filter(|deployment| deployment.environment == environment).collect();
        let latest = records.first();
        let workflow = workflow_for(environment);
        let evidence = match latest {
            Some(latest) => format!(
                "GitHub environment “{environment}” has {}, the latest on {}.",
                plural(records.len(), "deployment"),
                js::slice(&latest.created_at, 0, 10)
            ),
            None => format!("GitHub environment “{environment}” is defined but has no deployments yet."),
        };
        let branch = workflow
            .and_then(|reading| reading.push_branches.first().cloned())
            .or_else(|| (kind == EnvironmentKind::Production).then(|| default_branch.clone()));
        candidates.push(Candidate {
            kind,
            priority: if records.is_empty() { 60 } else { 100 },
            source: "GitHub deployments".into(),
            evidence,
            flow: flow(EnvironmentReadFrom::Deployment, branch, None, workflow.map(|reading| file_name(&reading.path)), Some(environment.to_string())),
            url: latest.and_then(|latest| latest.url.clone()),
        });
    }

    // 2. Deployment workflows: their triggers say what marks a release.
    for reading in &workflows {
        let file = file_name(&reading.path);
        let source = format!("{} workflow", reading.name);
        for environment in &reading.environments {
            let Some(kind) = environment_kind_for_name(environment) else { continue };
            let branch = reading.push_branches.first().cloned().or_else(|| reading.push_tags.is_empty().then(|| default_branch.clone()));
            candidates.push(Candidate {
                kind,
                priority: 70,
                source: source.clone(),
                evidence: format!("Workflow “{}” ({file}) deploys to the “{environment}” environment.", reading.name),
                flow: flow(EnvironmentReadFrom::Workflow, branch, reading.push_tags.first().cloned(), Some(file.clone()), None),
                url: None,
            });
        }
        if !reading.environments.is_empty() {
            continue;
        }
        if !reading.push_tags.is_empty() || reading.on_release {
            let evidence = if reading.push_tags.is_empty() {
                format!("Workflow “{}” ({file}) runs when a release is published.", reading.name)
            } else {
                format!("Workflow “{}” ({file}) runs when a tag matching {} is pushed.", reading.name, reading.push_tags.join(", "))
            };
            candidates.push(Candidate {
                kind: EnvironmentKind::Production,
                priority: 65,
                source: source.clone(),
                evidence,
                flow: flow(EnvironmentReadFrom::Workflow, Some(default_branch.clone()), reading.push_tags.first().cloned(), Some(file.clone()), None),
                url: None,
            });
            continue;
        }
        if let Some(production) = reading.push_branches.iter().find(|branch| DEFAULT_BRANCHES.contains(&branch.as_str()) || **branch == default_branch) {
            candidates.push(Candidate {
                kind: EnvironmentKind::Production,
                priority: 55,
                source: source.clone(),
                evidence: format!("Workflow “{}” ({file}) deploys on every push to {production}.", reading.name),
                flow: flow(EnvironmentReadFrom::Workflow, Some(production.clone()), None, Some(file.clone()), None),
                url: None,
            });
            continue;
        }
        if let Some(staging) = reading.push_branches.iter().find(|branch| environment_kind_for_name(branch) == Some(EnvironmentKind::Staging)) {
            candidates.push(Candidate {
                kind: EnvironmentKind::Staging,
                priority: 55,
                source: source.clone(),
                evidence: format!("Workflow “{}” ({file}) deploys on every push to {staging}.", reading.name),
                flow: flow(EnvironmentReadFrom::Workflow, Some(staging.clone()), None, Some(file.clone()), None),
                url: None,
            });
        }
    }

    // 3. Release tags and published releases.
    let release_tags: Vec<&RepoTag> = signals.tags.iter().filter(|tag| SEMVER_TAG.is_match(&tag.name)).collect();
    if !signals.releases.is_empty() || !release_tags.is_empty() {
        let latest_tag = signals.releases.first().map(|release| release.tag.clone()).or_else(|| release_tags.first().map(|tag| tag.name.clone()));
        let prefix = if latest_tag.as_deref().is_some_and(|tag| tag.starts_with('v')) { "v*" } else { "*" };
        let latest = latest_tag.unwrap_or_else(|| "undefined".into());
        let published = !signals.releases.is_empty();
        candidates.push(Candidate {
            kind: EnvironmentKind::Production,
            priority: if published { 50 } else { 40 },
            source: if published { "Published releases" } else { "Release tags" }.into(),
            evidence: if published {
                format!("{}, the latest {latest}.", plural(signals.releases.len(), "published release"))
            } else {
                format!("{}, the latest {latest}.", plural(release_tags.len(), "version tag"))
            },
            flow: flow(EnvironmentReadFrom::Tag, Some(default_branch.clone()), Some(prefix.into()), None, None),
            url: None,
        });
    }

    // 4. Branch-to-deploy conventions.
    for branch in &signals.branches {
        let kind = environment_kind_for_name(branch);
        let Some(kind) = kind.filter(|kind| matches!(kind, EnvironmentKind::Production | EnvironmentKind::Staging)) else { continue };
        if *branch == default_branch {
            continue;
        }
        candidates.push(Candidate {
            kind,
            priority: 30,
            source: "Branch convention".into(),
            evidence: format!("A long-lived “{branch}” branch exists next to {default_branch}."),
            flow: flow(EnvironmentReadFrom::Branch, Some(branch.clone()), None, None, None),
            url: None,
        });
    }

    // 5. Hosting config in the repository.
    for file in &signals.config_files {
        let Some(host) = hosting_for(file) else { continue };
        candidates.push(Candidate {
            kind: EnvironmentKind::Production,
            priority: 20,
            source: format!("{host} config"),
            evidence: format!("{file} configures {host} hosting for this repository."),
            flow: flow(EnvironmentReadFrom::Branch, Some(default_branch.clone()), None, None, None),
            url: None,
        });
    }

    let mut found = Vec::new();
    for (kind, name) in [(EnvironmentKind::Production, "Production"), (EnvironmentKind::Staging, "Staging"), (EnvironmentKind::Preview, "Preview")] {
        let mut of: Vec<&Candidate> = candidates.iter().filter(|candidate| candidate.kind == kind).collect();
        of.sort_by_key(|candidate| std::cmp::Reverse(candidate.priority));
        let Some(primary) = of.first() else { continue };
        let evidence: IndexSet<String> = of.iter().map(|candidate| candidate.evidence.clone()).collect();
        let sources: IndexSet<String> = of
            .iter()
            .map(|candidate| {
                let source = &candidate.source;
                source.strip_suffix(" workflow").or_else(|| source.strip_suffix(" config")).unwrap_or(source).to_string()
            })
            .collect();
        let base = if primary.priority >= 90 {
            EnvironmentConfidence::High
        } else if primary.priority >= 50 {
            EnvironmentConfidence::Medium
        } else {
            EnvironmentConfidence::Low
        };
        // Two independent signals that agree are worth a step; one signal alone stays where it was.
        let step = usize::from(sources.len() >= 2 && base != EnvironmentConfidence::High);
        let confidence = BY_RANK[(rank(base) + step).min(2)];
        let url = primary.url.clone().or_else(|| of.iter().find_map(|candidate| candidate.url.clone().filter(|url| !url.is_empty())));
        found.push(DetectedEnvironment {
            name: name.into(),
            kind,
            url,
            flow: primary.flow.clone(),
            confidence,
            source: primary.source.clone(),
            evidence: evidence.into_iter().collect(),
        });
    }
    found
}

/// `tagMatches`: whether a tag name matches a release pattern (`v*`, `release-*`, or an exact name).
pub fn tag_matches(pattern_text: Option<&str>, tag: &str) -> bool {
    let value = pattern_text.map(js::trim).unwrap_or_default();
    if value.is_empty() {
        return SEMVER_TAG.is_match(tag);
    }
    let escaped: Vec<String> = value.split('*').map(regex::escape).collect();
    Regex::new(&format!("(?R)^{}$", escaped.join(".*"))).is_ok_and(|matcher| matcher.is_match(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEPLOY: &str = "name: Deploy\non:\n  push:\n    branches: [main]\njobs:\n  ship:\n    runs-on: ubuntu-latest\n    environment: production\n    steps:\n      - run: flyctl deploy\n";
    const CI: &str = "name: CI\non:\n  pull_request:\n  push:\n    branches: [main]\njobs:\n  test:\n    runs-on: ubuntu-latest\n    steps:\n      - run: pnpm test\n";

    fn file(path: &str, content: &str) -> RepoWorkflowFile {
        RepoWorkflowFile { path: path.into(), content: content.into() }
    }

    fn signals() -> DeploymentSignals {
        DeploymentSignals { default_branch: "main".into(), branches: vec!["main".into()], ..Default::default() }
    }

    fn record(environment: &str, url: Option<&str>) -> DeploymentRecord {
        DeploymentRecord {
            environment: environment.into(),
            sha: "abc1234".into(),
            git_ref: "main".into(),
            state: "success".into(),
            created_at: "2026-11-10T10:00:00Z".into(),
            url: url.map(str::to_string),
        }
    }

    #[test]
    fn environment_names_map_to_kinds_and_unknown_names_stay_unknown() {
        assert_eq!(environment_kind_for_name("Production"), Some(EnvironmentKind::Production));
        assert_eq!(environment_kind_for_name("prod-eu"), Some(EnvironmentKind::Production));
        assert_eq!(environment_kind_for_name("Staging"), Some(EnvironmentKind::Staging));
        assert_eq!(environment_kind_for_name("Preview"), Some(EnvironmentKind::Preview));
        assert_eq!(environment_kind_for_name("preview-pr-12"), Some(EnvironmentKind::Preview));
        assert_eq!(environment_kind_for_name("sandbox-7"), None);
    }

    #[test]
    fn a_workflows_triggers_environments_and_deploy_intent_are_read() {
        let reading = read_workflow(&file(".github/workflows/deploy.yml", DEPLOY));
        assert_eq!(reading.name, "Deploy");
        assert!(reading.deploys);
        assert_eq!(reading.environments, vec!["production"]);
        assert_eq!(reading.push_branches, vec!["main"]);
        assert!(!read_workflow(&file(".github/workflows/ci.yml", CI)).deploys);
        let tags = read_workflow(&file(".github/workflows/release.yml", "name: Release\non:\n  push:\n    tags:\n      - 'v*'\njobs:\n  x:\n    steps:\n      - run: echo\n"));
        assert_eq!(tags.push_tags, vec!["v*"]);
        assert!(tags.deploys);
        let nested = read_workflow(&file("a.yml", "jobs:\n  x:\n    environment:\n      name: \"staging\" # here\n"));
        assert_eq!(nested.environments, vec!["staging"]);
        let inline = read_workflow(&file("b.yml", "on: x\njobs:\n  x:\n    environment: { name: qa, url: x }\n"));
        assert_eq!(inline.environments, vec!["qa"]);
    }

    #[test]
    fn deployment_records_make_a_high_confidence_production_read_from_deployments() {
        let found = detect_environments(&DeploymentSignals {
            environments: vec!["production".into()],
            deployments: vec![record("production", Some("https://app.test"))],
            workflows: vec![file(".github/workflows/deploy.yml", DEPLOY)],
            ..signals()
        });
        let production = found.iter().find(|item| item.kind == EnvironmentKind::Production).unwrap();
        assert_eq!(production.confidence, EnvironmentConfidence::High);
        assert_eq!(production.flow.read_from, EnvironmentReadFrom::Deployment);
        assert_eq!(production.flow.deployment.as_deref(), Some("production"));
        assert_eq!(production.flow.workflow.as_deref(), Some("deploy.yml"));
        assert_eq!(production.url.as_deref(), Some("https://app.test"));
        assert!(production.evidence.len() >= 2);
    }

    #[test]
    fn a_release_workflow_on_version_tags_is_production_read_from_its_tags() {
        let found = detect_environments(&DeploymentSignals {
            workflows: vec![file(".github/workflows/release.yml", "name: Release\non:\n  push:\n    tags: ['v*']\njobs:\n  x:\n    steps:\n      - run: echo\n")],
            tags: vec![RepoTag { name: "v1.2.0".into(), sha: "abc".into(), date: None }],
            ..signals()
        });
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].flow.workflow.as_deref(), Some("release.yml"));
        assert_eq!(found[0].flow.tag.as_deref(), Some("v*"));
        assert_eq!(found[0].confidence, EnvironmentConfidence::High);
    }

    #[test]
    fn plain_ci_is_not_a_deployment_and_nothing_is_invented() {
        assert!(detect_environments(&DeploymentSignals { workflows: vec![file("ci.yml", CI)], ..signals() }).is_empty());
        assert!(detect_environments(&signals()).is_empty());
    }

    #[test]
    fn branch_conventions_and_hosting_config_are_low_confidence() {
        let branch = detect_environments(&DeploymentSignals { branches: vec!["main".into(), "production".into()], ..signals() });
        assert_eq!(branch[0].confidence, EnvironmentConfidence::Low);
        assert_eq!(branch[0].flow.branch.as_deref(), Some("production"));
        let config = detect_environments(&DeploymentSignals { config_files: vec!["fly.toml".into()], ..signals() });
        assert_eq!(config[0].source, "Fly.io config");
    }

    #[test]
    fn staging_and_preview_deployments_are_found_beside_production() {
        let found = detect_environments(&DeploymentSignals {
            environments: vec!["Production".into(), "Staging".into(), "Preview".into()],
            deployments: vec![record("Staging", None)],
            ..signals()
        });
        let kinds: Vec<EnvironmentKind> = found.iter().map(|item| item.kind).collect();
        assert_eq!(kinds, vec![EnvironmentKind::Production, EnvironmentKind::Staging, EnvironmentKind::Preview]);
        assert_eq!(found[0].confidence, EnvironmentConfidence::Medium);
        assert_eq!(found[1].confidence, EnvironmentConfidence::High);
    }

    #[test]
    fn tag_patterns_match_release_tags() {
        assert!(tag_matches(Some("v*"), "v1.2.0"));
        assert!(!tag_matches(Some("v*"), "nightly"));
        assert!(tag_matches(None, "1.4.0"));
        assert!(tag_matches(Some("release-*"), "release-2026-11"));
        assert!(!tag_matches(Some("v1.2"), "v1x2"));
    }
}
