//! Harness detection.
//!
//! The control plane must not assume which agent CLIs exist. Every runtime
//! probes its own machine and reports what is installed, what version, and
//! what is installed but unusable. Probes are strictly read-only: a version
//! flag, nothing that starts a session or spends tokens.

use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use autopilot_contracts::harness::{DetectedHarness, HarnessConfigCandidate, HarnessConfigCandidateKind, HarnessStatus};
use autopilot_contracts::harnesses::{harness_catalog, harness_definition, HarnessConfigLayout, HarnessSpec};
use autopilot_worker_kit::binaries::{is_executable, which_all};
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::paths::{expand_home, home_dir};
use regex::Regex;

const PROBE_TIMEOUT: Duration = Duration::from_secs(4);
const CACHE_TTL: Duration = Duration::from_secs(30);

static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)\b").unwrap());
static CACHE: Mutex<Option<(Instant, Vec<DetectedHarness>)>> = Mutex::new(None);

fn first_version(text: &str) -> Option<String> {
    VERSION.captures(text).map(|caps| caps[1].to_owned())
}

fn real(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

async fn detect_one(spec: HarnessSpec) -> DetectedHarness {
    let base = DetectedHarness {
        id: spec.id.clone(),
        name: spec.name.clone(),
        installed: false,
        status: HarnessStatus::Missing,
        path: None,
        others: Vec::new(),
        version: None,
        adapter: spec.adapter.clone(),
        detail: "not on PATH".into(),
        homepage: spec.homepage.clone(),
        checked_at: autopilot_contracts::js::now_iso(),
        models: None,
        signed_in: None,
    };
    // Locations a harness may live in without being linked onto PATH (a CLI
    // bundled inside a .app), then every installation on PATH.
    let mut candidates: Vec<PathBuf> = spec.extra_paths.iter().flatten().map(|raw| expand_home(raw)).filter(|path| is_executable(path)).collect();
    let mut seen: Vec<PathBuf> = Vec::new();
    for binary in &spec.binaries {
        for candidate in which_all(binary, &[]) {
            let resolved = real(&candidate);
            if seen.contains(&resolved) {
                continue;
            }
            seen.push(resolved);
            candidates.push(candidate);
        }
    }
    if candidates.is_empty() {
        return base;
    }
    let others = |chosen: &Path| candidates.iter().filter(|other| other.as_path() != chosen).map(|p| p.display().to_string()).collect::<Vec<_>>();

    // Probe every installation and take the first that works; report the
    // first failure otherwise, since that is the one the user's shell runs.
    let mut first_failure: Option<(PathBuf, String, Option<String>)> = None;
    for candidate in &candidates {
        let probe = command::output(
            &candidate.display().to_string(),
            &spec.version_args,
            CommandOptions { env: vec![("NO_COLOR".into(), "1".into()), ("CI".into(), "1".into())], timeout: Some(PROBE_TIMEOUT), ..Default::default() },
        )
        .await;
        let text = format!("{}\n{}", probe.stdout, probe.stderr);
        if probe.ok() {
            let version = first_version(&text);
            return DetectedHarness {
                installed: true,
                status: HarnessStatus::Ready,
                path: Some(candidate.display().to_string()),
                others: others(candidate),
                detail: version.as_ref().map(|v| format!("v{v}")).unwrap_or_else(|| "ready".into()),
                version,
                ..base
            };
        }
        if first_failure.is_none() {
            let source = if probe.stderr.is_empty() { &probe.stdout } else { &probe.stderr };
            let reason = source.split('\n').find(|line| !line.trim().is_empty()).map(str::to_owned).unwrap_or_else(|| format!("exit {}", probe.code));
            first_failure = Some((candidate.clone(), autopilot_contracts::js::truncate(reason.trim(), 300), first_version(&text)));
        }
    }
    let (path, detail, version) = first_failure.unwrap_or_else(|| (candidates[0].clone(), "could not be started".into(), None));
    DetectedHarness { installed: true, status: HarnessStatus::Broken, others: others(&path), path: Some(path.display().to_string()), version, detail, ..base }
}

/// Every catalogued harness as this machine has it, cached for 30 s unless forced.
pub async fn detect_harnesses(force: bool) -> Vec<DetectedHarness> {
    if !force {
        if let Some((at, harnesses)) = CACHE.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            if at.elapsed() < CACHE_TTL {
                return harnesses;
            }
        }
    }
    let mut harnesses = futures::future::join_all(harness_catalog().into_iter().map(detect_one)).await;
    for harness in harnesses.iter_mut().filter(|h| h.installed && h.status == HarnessStatus::Ready) {
        harness.signed_in = harness.adapter.as_deref().and_then(crate::registry::harness).and_then(|module| module.signed_in());
    }
    *CACHE.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), harnesses.clone()));
    harnesses
}

fn status_word<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Cheap change signature so the runtime only re-registers when something moved.
pub fn harness_signature(harnesses: &[DetectedHarness]) -> String {
    let mut rows: Vec<String> = harnesses
        .iter()
        .map(|h| {
            let models = match h.models.as_ref() {
                Some(catalog) => format!(
                    "{}:{}:{}:{}",
                    status_word(&catalog.status),
                    if catalog.stale { "stale" } else { "" },
                    catalog.checked_at.as_deref().unwrap_or_default(),
                    catalog.models.iter().map(|m| format!("{}{}", m.id, if m.default == Some(true) { "*" } else { "" })).collect::<Vec<_>>().join(",")
                ),
                None => "no-models".into(),
            };
            let signed_in = match h.signed_in {
                Some(true) => "signed-in",
                Some(false) => "signed-out",
                None => "",
            };
            format!("{}:{}:{}:{}:{signed_in}:{models}", h.id, status_word(&h.status), h.version.as_deref().unwrap_or_default(), h.path.as_deref().unwrap_or_default())
        })
        .collect();
    rows.sort();
    rows.join("|")
}

/// Adapters this machine can actually drive right now.
pub fn usable_adapters(harnesses: &[DetectedHarness]) -> Vec<String> {
    harnesses.iter().filter(|h| h.installed && h.status == HarnessStatus::Ready).filter_map(|h| h.adapter.clone()).collect()
}

/// Where a harness keeps its configuration, and how it is pointed elsewhere.
pub fn config_layout(harness_id: &str) -> HarnessConfigLayout {
    harness_definition(harness_id).and_then(|definition| definition.config_layout).unwrap_or(HarnessConfigLayout {
        dirs: Vec::new(),
        files: Some(Vec::new()),
        config_dir_env: None,
        subdir: None,
        profile_files: None,
        login_files: None,
    })
}

fn count_entries(dir: &Path) -> i64 {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    !name.starts_with('.') || name == ".claude.json"
                })
                .count() as i64
        })
        .unwrap_or(0)
}

/// Importable config locations, found by directory rather than registry:
/// whatever the user has on disk, including `~/.claude-work` style variants.
pub fn detect_config_candidates() -> Vec<HarnessConfigCandidate> {
    let home = home_dir();
    if home.as_os_str().is_empty() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    for spec in harness_catalog() {
        let layout = config_layout(&spec.id);
        for dir in &layout.dirs {
            let base = home.join(dir);
            let parent = base.parent().map(Path::to_path_buf).unwrap_or_else(|| home.clone());
            let base_name = base.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let prefix = format!("{base_name}-");
            // Variants do not require the default directory to exist.
            let mut names: Vec<String> = Vec::new();
            if base.is_dir() {
                names.push(base_name.clone());
            }
            if let Ok(entries) = std::fs::read_dir(&parent) {
                for entry in entries.filter_map(Result::ok) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with(&prefix) && parent.join(&name).is_dir() {
                        names.push(name);
                    }
                }
            }
            // Default first, then variants alphabetically so the list is stable.
            names.sort_by(|a, b| match (a == &base_name, b == &base_name) {
                (true, _) => std::cmp::Ordering::Less,
                (_, true) => std::cmp::Ordering::Greater,
                _ => autopilot_contracts::js::locale_compare(a, b),
            });
            for name in names {
                let full = parent.join(&name);
                let label = if name == base_name { "Default".to_owned() } else { name[prefix.len()..].to_owned() };
                candidates.push(HarnessConfigCandidate {
                    harness_id: spec.id.clone(),
                    path: full.display().to_string(),
                    label: if label.is_empty() { name.clone() } else { label },
                    kind: HarnessConfigCandidateKind::Dir,
                    files: count_entries(&full),
                    already_imported: false,
                });
            }
        }
        for file in layout.files.iter().flatten() {
            let full = home.join(file);
            if full.is_file() {
                candidates.push(HarnessConfigCandidate {
                    harness_id: spec.id.clone(),
                    path: full.display().to_string(),
                    label: file.clone(),
                    kind: HarnessConfigCandidateKind::File,
                    files: 1,
                    already_imported: false,
                });
            }
        }
    }
    candidates
}

/// Change signature of the config candidates.
pub fn candidates_signature(candidates: &[HarnessConfigCandidate]) -> String {
    let mut rows: Vec<String> = candidates.iter().map(|c| format!("{}:{}:{}", c.harness_id, c.path, c.files)).collect();
    rows.sort();
    rows.join("|")
}
