//! A harness is named only by its own plugin. Shared code, other plugins, the
//! native app and the worker reach harnesses through their served
//! definitions, so adding or removing one touches only its plugin.
//!
//! The driven harnesses are read from `plugins/harness-*/definition.json`.
//! Rust lines from a file's `#[cfg(test)]` onward are tests and may name one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use autopilot_contracts::harnesses::plugin_harness_definitions;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("the repository root exists")
}

/// The harnesses a plugin drives: those whose definition names an adapter.
fn driven_ids() -> Vec<String> {
    let root = repo_root();
    let mut ids = Vec::new();
    for entry in std::fs::read_dir(root.join("plugins")).unwrap() {
        let file = entry.unwrap().path().join("definition.json");
        let Ok(text) = std::fs::read_to_string(&file) else { continue };
        for definition in plugin_harness_definitions(&text).unwrap_or_else(|error| panic!("{}: {error}", file.display())) {
            let value = serde_json::to_value(&definition).unwrap();
            if value.get("adapter").and_then(serde_json::Value::as_str).is_some() {
                ids.push(definition.id().to_string());
            }
        }
    }
    ids.sort();
    assert!(ids.len() >= 2, "the harness plugins define their harnesses: {ids:?}");
    ids
}

/// Lines under `paths` that match `pattern`, untracked files included, leaving
/// out Rust test code.
fn code_matches(pattern: &str, paths: &[&str]) -> Vec<String> {
    let root = repo_root();
    let output = Command::new("git")
        .args(["grep", "--untracked", "-nE", pattern, "--"])
        .args(paths)
        .current_dir(&root)
        .output()
        .expect("git runs");
    // git grep exits 1 when nothing matches: that is the passing case.
    assert!(output.status.success() || output.status.code() == Some(1), "git grep failed: {}", String::from_utf8_lossy(&output.stderr));
    let mut test_start: HashMap<String, usize> = HashMap::new();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| {
            let mut parts = line.splitn(3, ':');
            let (file, number) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            if !file.ends_with(".rs") {
                return true;
            }
            let start = *test_start.entry(file.to_string()).or_insert_with(|| {
                let text = std::fs::read_to_string(root.join(file)).unwrap_or_default();
                text.lines().position(|line| line.contains("#[cfg(test)]")).map_or(usize::MAX, |index| index + 1)
            });
            number.parse::<usize>().is_ok_and(|number| number < start)
        })
        .map(str::to_string)
        .collect()
}

fn quoted(ids: &[String]) -> String {
    format!("[\"']({})[\"']", ids.join("|"))
}

#[test]
fn shared_code_names_no_harness() {
    let found = code_matches(&quoted(&driven_ids()), &["crates/contracts/src", "packages/contracts/src", ":!*.test.ts"]);
    assert!(found.is_empty(), "harness ids in shared code:\n{}", found.join("\n"));
}

#[test]
fn a_harness_plugin_names_no_other_harness_and_no_other_plugin_names_one() {
    let ids = driven_ids();
    for id in &ids {
        let others: Vec<String> = ids.iter().filter(|other| *other != id).cloned().collect();
        let found = code_matches(&quoted(&others), &[&format!("plugins/harness-{id}"), &format!("apps/worker/plugins/harness-{id}"), ":!*.test.ts"]);
        assert!(found.is_empty(), "the {id} harness plugin names another harness:\n{}", found.join("\n"));
    }
    let found = code_matches(&quoted(&ids), &["plugins", ":!plugins/harness-*/**", ":!*.test.ts"]);
    assert!(found.is_empty(), "harness ids in a plugin that is not a harness:\n{}", found.join("\n"));
}

#[test]
fn the_native_app_and_the_worker_name_no_harness_outside_their_tests() {
    let pattern = format!("\"({})\"", driven_ids().join("|"));
    let native = code_matches(
        &pattern,
        &[
            "apps/native/shared/src",
            "apps/native/engineering/src",
            "apps/native/ui/src",
            "apps/native/chat/src",
            "apps/native/plugin/src",
            "apps/native/kit/src",
            "apps/native/plugins",
        ],
    );
    assert!(native.is_empty(), "native code reads harnesses from their served definitions:\n{}", native.join("\n"));
    let worker = code_matches(&pattern, &["apps/worker/src", "apps/worker/kit/src"]);
    assert!(worker.is_empty(), "the worker's shared code reaches harnesses through their plugins:\n{}", worker.join("\n"));
}
