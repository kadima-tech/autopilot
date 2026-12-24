//! The user's configuration for a device on their own computer: what they wrote for their harnesses. Sign-ins and
//! secrets stay behind.

use std::path::Path;

use anyhow::Result;
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::paths::home_dir;
use serde_json::{Map, Value};

const MIRRORED: [(&str, &[&str]); 4] = [
    (".claude", &["CLAUDE.md", "skills", "agents", "commands", "rules", "output-styles"]),
    (".codex", &["AGENTS.md", "prompts", "skills"]),
    (".config/opencode", &["AGENTS.md", "agent", "agents", "command", "commands", "skills"]),
    (".agents", &["skills"]),
];
const CLAUDE_SETTINGS: &str = ".claude/settings.json";
/// The settings that neither hold a secret nor name a program on this computer.
const SETTINGS: [&str; 8] = ["model", "permissions", "language", "outputStyle", "attribution", "includeCoAuthoredBy", "alwaysThinkingEnabled", "effortLevel"];
const LEFT_OUT: [&str; 7] = [".git", "node_modules", ".venv", "target", "auth.json", "credentials.json", ".credentials.json"];
const SECRET_ENDINGS: [&str; 5] = [".pem", ".key", ".p12", ".pfx", ".keystore"];

const MAX_DEPTH: usize = 10;
const MAX_FILE: u64 = 4 << 20;
const MAX_ALL: usize = 64 << 20;
/// The user of the device image.
const USER: u64 = 1000;

pub fn archive() -> Result<Vec<u8>> {
    archive_of(&home_dir())
}

fn archive_of(home: &Path) -> Result<Vec<u8>> {
    let mut archive = tar::Builder::new(Vec::new());
    for (dir, entries) in MIRRORED {
        for entry in entries {
            add(&mut archive, &home.join(dir).join(entry), &format!("{dir}/{entry}"), 0)?;
        }
    }
    if let Some(settings) = std::fs::read_to_string(home.join(CLAUDE_SETTINGS)).ok().and_then(|text| plain_settings(&text)) {
        put(&mut archive, CLAUDE_SETTINGS, tar::EntryType::Regular, 0o644, &settings)?;
    }
    Ok(archive.into_inner()?)
}

fn plain_settings(text: &str) -> Option<Vec<u8>> {
    let settings: Map<String, Value> = serde_json::from_str(text).ok()?;
    let kept: Map<String, Value> = settings.into_iter().filter(|(key, _)| SETTINGS.contains(&key.as_str())).collect();
    serde_json::to_vec_pretty(&kept).ok().filter(|_| !kept.is_empty())
}

fn left_out(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    LEFT_OUT.contains(&name.as_str()) || name.starts_with(".env") || SECRET_ENDINGS.iter().any(|ending| name.ends_with(ending))
}

/// Skills are often links to a folder elsewhere, so links are followed.
fn add(archive: &mut tar::Builder<Vec<u8>>, from: &Path, to: &str, depth: usize) -> Result<()> {
    let Ok(meta) = std::fs::metadata(from) else { return Ok(()) };
    if depth > MAX_DEPTH || archive.get_ref().len() > MAX_ALL {
        return Ok(());
    }
    if meta.is_file() {
        if let Some(bytes) = (meta.len() <= MAX_FILE).then(|| std::fs::read(from).ok()).flatten() {
            put(archive, to, tar::EntryType::Regular, if runnable(&meta) { 0o755 } else { 0o644 }, &bytes)?;
        }
        return Ok(());
    }
    put(archive, to, tar::EntryType::Directory, 0o755, &[])?;
    let mut entries: Vec<_> = std::fs::read_dir(from).into_iter().flatten().flatten().collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        if let Some(name) = entry.file_name().to_str().filter(|name| !left_out(name)) {
            add(archive, &entry.path(), &format!("{to}/{name}"), depth + 1)?;
        }
    }
    Ok(())
}

fn runnable(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    return std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

pub(super) fn put(archive: &mut tar::Builder<Vec<u8>>, path: &str, kind: tar::EntryType, mode: u32, bytes: &[u8]) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_uid(USER);
    header.set_gid(USER);
    header.set_size(bytes.len() as u64);
    Ok(archive.append_data(&mut header, path, bytes)?)
}

/// Whose name goes on the commits a device makes.
pub async fn git_identity() -> Vec<(String, String)> {
    let mut env = Vec::new();
    for (key, name) in [("user.name", "AUTOPILOT_GIT_NAME"), ("user.email", "AUTOPILOT_GIT_EMAIL")] {
        let out = command::output("git", &["config", "--global", key], CommandOptions::default()).await;
        let value = out.stdout.trim();
        if out.ok() && !value.is_empty() {
            env.push((name.to_owned(), value.to_owned()));
        }
    }
    env
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Read as _;

    #[test]
    fn what_the_user_wrote_comes_along_and_sign_ins_and_secrets_do_not() {
        let (home, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let write = |path: &str, body: &str| {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        for (path, body) in [
            (".claude/CLAUDE.md", "be brief"),
            (".claude/.credentials.json", "login"),
            (".claude/settings.json", r#"{"model":"opus","env":{"TOKEN":"t"},"apiKeyHelper":"/bin/key","hooks":{}}"#),
            (".codex/auth.json", "login"),
            (".codex/AGENTS.md", "be kind"),
            (".claude/projects/chat.jsonl", "talk"),
        ] {
            write(path, body);
        }
        for (name, body) in [("SKILL.md", "review"), (".env", "SECRET=1"), ("auth.json", "login"), ("me.pem", "key")] {
            std::fs::write(elsewhere.path().join(name), body).unwrap();
        }
        std::fs::create_dir_all(home.path().join(".claude/skills")).unwrap();
        std::os::unix::fs::symlink(elsewhere.path(), home.path().join(".claude/skills/review")).unwrap();
        std::os::unix::fs::symlink(home.path().join(".claude/skills"), elsewhere.path().join("loop")).unwrap();

        let packed = archive_of(home.path()).unwrap();
        let mut files = std::collections::BTreeMap::new();
        for entry in tar::Archive::new(packed.as_slice()).entries().unwrap() {
            let mut entry = entry.unwrap();
            assert_eq!(entry.header().uid().unwrap(), USER);
            let mut body = String::new();
            entry.read_to_string(&mut body).unwrap();
            files.insert(entry.path().unwrap().display().to_string(), body);
        }
        assert_eq!(files[".claude/CLAUDE.md"], "be brief");
        assert_eq!(files[".codex/AGENTS.md"], "be kind");
        assert_eq!(files[".claude/skills/review/SKILL.md"], "review");
        assert_eq!(serde_json::from_str::<Value>(&files[".claude/settings.json"]).unwrap(), serde_json::json!({ "model": "opus" }));
        assert!(!files.keys().any(|path| ["auth", "credentials", ".env", ".pem", "projects"].iter().any(|part| path.contains(part))), "{:?}", files.keys());
        assert!(files.values().all(|body| !body.contains("login") && !body.contains("SECRET")));
    }
}
