//! Lease attachments written into the run's worktree.
//!
//! Everything the harness needs travels with the lease. Images go under
//! `.autopilot/attachments`, which is excluded from the commit, and the
//! prompt names their absolute paths so a vision-capable harness can open
//! them with its normal file tool.

use std::path::{Path, PathBuf};

use autopilot_contracts::attachments::AttachmentData;
use autopilot_worker_kit::git::common_git_dir;
use base64::Engine;

const ATTACHMENT_DIR: &str = ".autopilot/attachments";
const IGNORE_PATTERN: &str = ".autopilot/";

pub struct Materialised {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
}

fn mime_extension(mime: &str) -> Option<&'static str> {
    match mime.to_lowercase().as_str() {
        "image/png" => Some(".png"),
        "image/jpeg" | "image/jpg" => Some(".jpg"),
        "image/gif" => Some(".gif"),
        "image/webp" => Some(".webp"),
        "image/avif" => Some(".avif"),
        _ => None,
    }
}

fn safe_filename(name: &str, mime: &str, index: usize) -> String {
    let path = Path::new(name);
    let extension = path.extension().map(|ext| format!(".{}", ext.to_string_lossy().to_lowercase())).unwrap_or_default();
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut base = String::new();
    let mut in_run = false;
    for ch in stem.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '.' | '_' | '-') {
            base.push(ch);
            in_run = false;
        } else if !in_run {
            base.push('-');
            in_run = true;
        }
    }
    let base: String = base.trim_matches('-').chars().take(60).collect();
    let valid_ext = extension.len() > 1 && extension[1..].chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let suffix = mime_extension(mime).map(str::to_owned).unwrap_or_else(|| if valid_ext { extension } else { ".png".into() });
    format!("{:02}-{}{suffix}", index + 1, if base.is_empty() { "image" } else { &base })
}

/// Keep materialised images out of the platform-owned commit, through the
/// repository's shared exclude file. Not fatal when it cannot be written.
async fn ignore_attachment_dir(worktree: &Path) {
    let Ok(common) = common_git_dir(worktree).await else { return };
    let exclude = common.join("info").join("exclude");
    let existing = tokio::fs::read_to_string(&exclude).await.unwrap_or_default();
    if existing.lines().any(|line| line.trim() == IGNORE_PATTERN) {
        return;
    }
    let _ = tokio::fs::create_dir_all(common.join("info")).await;
    let lead = if !existing.is_empty() && !existing.ends_with('\n') { "\n" } else { "" };
    let _ = tokio::fs::write(&exclude, format!("{existing}{lead}{IGNORE_PATTERN}\n")).await;
}

/// Write the attachments and return them with the prompt section naming them.
pub async fn prepare_attachments(worktree: &Path, attachments: &[AttachmentData]) -> anyhow::Result<(Vec<Materialised>, String)> {
    if attachments.is_empty() {
        return Ok((Vec::new(), String::new()));
    }
    let dir = worktree.join(ATTACHMENT_DIR);
    tokio::fs::create_dir_all(&dir).await?;
    ignore_attachment_dir(worktree).await;
    let mut files = Vec::new();
    for (index, attachment) in attachments.iter().enumerate() {
        let meta = &attachment.attachment;
        let target = dir.join(safe_filename(&meta.name, &meta.mime_type, index));
        let bytes = base64::engine::general_purpose::STANDARD.decode(attachment.data.trim()).unwrap_or_default();
        tokio::fs::write(&target, bytes).await?;
        files.push(Materialised { id: meta.id.clone(), name: meta.name.clone(), path: target });
    }
    let mut lines = vec![
        "## Attached images".to_owned(),
        String::new(),
        "These images belong to this work: attached by the user (to this message or an earlier one in the conversation) or taken from the ticket it came from, such as a bug report's screenshot. Open them with your file-reading tool when the task depends on what they show:".to_owned(),
    ];
    for file in &files {
        let name: String = file.name.replace(['\r', '\n'], " ");
        lines.push(format!("- `{}` ({})", file.path.display(), autopilot_contracts::js::truncate(&name, 200)));
    }
    Ok((files, lines.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_numbered_and_safe() {
        assert_eq!(safe_filename("My Screen Shot.PNG", "image/png", 0), "01-my-screen-shot.png");
        assert_eq!(safe_filename("weird", "application/octet-stream", 2), "03-weird.png");
        assert_eq!(safe_filename("x.webp", "", 9), "10-x.webp");
        assert_eq!(safe_filename("!!!", "image/jpeg", 0), "01-image.jpg");
    }
}
