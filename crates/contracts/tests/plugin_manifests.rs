use std::path::{Path, PathBuf};

use autopilot_contracts::parse;
use autopilot_contracts::workspace::{manifest_problem, PluginManifest, PLUGIN_MANIFEST_FILE};
use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn refusal(value: &Value) -> Option<String> {
    match parse::<PluginManifest>(value) {
        Ok(manifest) => manifest_problem(&manifest),
        Err(error) => Some(error.message().to_string()),
    }
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            markdown_files(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "md") {
            out.push(path);
        }
    }
}

#[test]
fn every_plugin_in_the_repository_has_a_manifest_this_build_installs() {
    let root = root();
    let mut files: Vec<_> = std::fs::read_dir(root.join("plugins")).unwrap().map(|entry| entry.unwrap().path().join("plugin.json")).collect();
    files.extend(std::fs::read_dir(root.join("examples/plugins")).unwrap().map(|entry| entry.unwrap().path().join(PLUGIN_MANIFEST_FILE)));
    assert!(files.len() > 2);
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
        assert_eq!(refusal(&serde_json::from_str(&text).unwrap()), None, "{}", file.display());
    }
}

#[test]
fn every_example_manifest_in_the_docs_is_one_this_build_installs() {
    let mut pages = Vec::new();
    markdown_files(&root().join("docs"), &mut pages);
    let mut checked = 0;
    for page in pages {
        let text = std::fs::read_to_string(&page).unwrap();
        for block in text.split("```json").skip(1) {
            let body = block.split("```").next().unwrap_or_default();
            if !body.contains("\"manifestVersion\"") {
                continue;
            }
            let value: Value = serde_json::from_str(body).unwrap_or_else(|error| panic!("{}: a manifest example is not JSON: {error}", page.display()));
            assert_eq!(refusal(&value), None, "{}", page.display());
            checked += 1;
        }
    }
    assert!(checked > 0, "the docs show at least one manifest");
}

#[test]
fn a_manifest_this_build_cannot_install_is_refused() {
    let good = serde_json::json!({ "manifestVersion": 1, "id": "acme.ok", "name": "Ok", "version": "1", "source": { "kind": "path", "path": "." } });
    assert_eq!(refusal(&good), None);
    let mut newer = good.clone();
    newer["manifestVersion"] = 99.into();
    assert!(refusal(&newer).unwrap().contains("manifest version 99"));
    let mut worker = good;
    worker["worker"] = serde_json::json!({ "entry": "w.mjs", "api": 1 });
    assert!(refusal(&worker).unwrap().contains("worker:execute"));
}
