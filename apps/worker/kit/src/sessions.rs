use std::path::{Component, Path, PathBuf};

use serde_json::json;

use crate::context::AdapterContext;

/// One file of a harness's conversation, by its path below the folder that holds the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// A session id names files, so it must not name a path.
pub fn is_file_name(session_id: &str) -> bool {
    !session_id.is_empty() && session_id.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
}

/// Reads a file, or every file below a folder, relative to `root`. What is missing is left out.
pub fn read_below(root: &Path, relative: &Path) -> std::io::Result<Vec<SessionFile>> {
    let path = root.join(relative);
    let Ok(meta) = std::fs::symlink_metadata(&path) else { return Ok(Vec::new()) };
    if meta.is_file() {
        let named = relative.components().map(|part| part.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
        return Ok(vec![SessionFile { path: named, bytes: std::fs::read(&path)? }]);
    }
    let mut files = Vec::new();
    if meta.is_dir() {
        for entry in std::fs::read_dir(&path)? {
            files.extend(read_below(root, &relative.join(entry?.file_name()))?);
        }
    }
    Ok(files)
}

/// Writes files below `root`, and refuses a path that leaves it.
pub fn write_below(root: &Path, files: &[SessionFile]) -> std::io::Result<()> {
    for file in files {
        let relative = PathBuf::from(&file.path);
        if file.path.is_empty() || !relative.components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{} leaves the conversation's folder", file.path)));
        }
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &file.bytes)?;
        #[cfg(unix)]
        crate::tree::set_mode(&path, 0o600);
    }
    Ok(())
}

/// `text` as harnesses put a path in a name or a URI; the bytes in `keep` stay as they are.
pub fn percent_encoded(text: &str, keep: &[u8]) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) || keep.contains(&byte);
    text.bytes().map(|byte| if plain(byte) { char::from(byte).to_string() } else { format!("%{byte:02X}") }).collect()
}

/// The harness says which conversation this is, for a later turn or another computer to continue it.
pub fn report_session(ctx: &AdapterContext, session_id: &str) {
    let resumed = ctx.resume_session_id.as_deref() == Some(session_id);
    ctx.emit("session.started", json!({ "sessionId": session_id, "resumable": true, "resumed": resumed }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_is_read_with_its_folders_and_never_written_outside_its_own() {
        let from = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(from.path().join("s1/subagents")).unwrap();
        std::fs::write(from.path().join("s1/subagents/a.jsonl"), "a").unwrap();
        let files = read_below(from.path(), Path::new("s1")).unwrap();
        assert_eq!(files, [SessionFile { path: "s1/subagents/a.jsonl".into(), bytes: b"a".to_vec() }]);
        assert!(read_below(from.path(), Path::new("missing")).unwrap().is_empty());
        let to = tempfile::tempdir().unwrap();
        write_below(to.path(), &files).unwrap();
        assert_eq!(std::fs::read(to.path().join("s1/subagents/a.jsonl")).unwrap(), b"a");
        for path in ["../out", "/etc/out", "a/../../out", ""] {
            assert!(write_below(to.path(), &[SessionFile { path: path.into(), bytes: Vec::new() }]).is_err(), "{path}");
        }
        assert!(is_file_name("0198-ab_c") && !is_file_name("../x") && !is_file_name(""));
    }
}
