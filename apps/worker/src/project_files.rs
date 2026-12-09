//! Project vault files in a run's checkout.
//!
//! A workstream lease carries the repository's local configuration files
//! (`.env`, keys) as ciphertext. They are decrypted with the vault key and
//! written into the worktree, where the agent can read them, and kept out of
//! what the run commits and pushes three ways: the repository's
//! `info/exclude`, the platform's staging (which unstages them), and
//! [`assert_no_project_files_pushed`] before every push.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use autopilot_contracts::project_vault::{decrypt_project_vault_file, project_vault_path_error, LeaseProjectFile, ProjectVaultFileRef};
use autopilot_worker_kit::git::{exclude_from_commits, git, literal_exclude_pattern};
use autopilot_worker_kit::project_files::{record_project_files, recorded_project_files, RecordedProjectFile};
use sha2::{Digest, Sha256};

/// A value shorter than this is too likely to be an ordinary word to redact.
const MIN_SECRET_CHARS: usize = 8;
/// A non-dotenv file larger than this is not redacted as one value.
const MAX_WHOLE_FILE_SECRET: usize = 16 * 1024;

fn is_dotenv(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    name == ".env" || name.starts_with(".env.") || name.ends_with(".env")
}

/// What a restored file adds to the run's redactor: every value of a dotenv
/// file, or the whole of another small text file (a key).
pub fn project_file_secrets(path: &str, bytes: &[u8]) -> Vec<String> {
    let Ok(text) = std::str::from_utf8(bytes) else { return Vec::new() };
    let long_enough = |value: &str| value.chars().count() >= MIN_SECRET_CHARS;
    if !is_dotenv(path) {
        let whole = text.trim();
        let small = bytes.len() <= MAX_WHOLE_FILE_SECRET && !text.contains('\0');
        return if small && long_enough(whole) { vec![whole.to_owned()] } else { Vec::new() };
    }
    let mut secrets = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((_, raw)) = line.split_once('=') else { continue };
        let raw = raw.trim();
        let quoted = ['"', '\''].into_iter().find(|quote| raw.len() >= 2 && raw.starts_with(*quote) && raw.ends_with(*quote));
        let value = match quoted {
            Some(_) => &raw[1..raw.len() - 1],
            None => raw.split(" #").next().unwrap_or(raw).trim_end(),
        };
        if long_enough(value) && !secrets.iter().any(|known| known == value) {
            secrets.push(value.to_owned());
        }
    }
    secrets
}

async fn tracked(worktree: &Path, path: &str) -> bool {
    git(worktree, &["ls-files", "--error-unmatch", "--", path]).await.is_ok()
}

/// Where `path` lands inside the worktree, refusing anything that would
/// write outside it, also through a symlinked directory. `refused` opens
/// each refusal, such as `project file "x" was not restored`.
async fn contained_target(worktree: &Path, real_root: &Path, path: &str, refused: &str) -> anyhow::Result<PathBuf> {
    if let Some(error) = project_vault_path_error(path) {
        bail!("{refused}: {error}.");
    }
    let target = worktree.join(path);
    let mut parent = target.parent().map(Path::to_path_buf).unwrap_or_else(|| worktree.to_path_buf());
    while tokio::fs::symlink_metadata(&parent).await.is_err() {
        if !parent.pop() {
            break;
        }
    }
    let real_parent = tokio::fs::canonicalize(&parent).await.unwrap_or(parent);
    if !real_parent.starts_with(real_root) {
        bail!("{refused}: its path leaves the checkout.");
    }
    if let Ok(meta) = tokio::fs::symlink_metadata(&target).await {
        if !meta.is_file() {
            bail!("{refused}: a link or a folder is already at that path.");
        }
    }
    Ok(target)
}

fn not_restored(path: &str) -> String {
    format!("project file \"{path}\" was not restored")
}

async fn write_with_mode(target: &Path, bytes: &[u8], mode: i64) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    // A read-only copy from an earlier run cannot be written over.
    let _ = tokio::fs::remove_file(target).await;
    tokio::fs::write(target, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(target, std::fs::Permissions::from_mode((mode & 0o777) as u32)).await?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

/// Decrypt the lease's vault files into the worktree and record them.
///
/// A file git tracks at the same path wins: the vault's copy is not written.
/// Files restored by an earlier run that the vault no longer holds are
/// removed. `redact` is given every secret-looking value before anything is
/// written, and `note` the lines for the person watching (names only).
pub async fn restore_project_files(
    worktree: &Path,
    files: &[LeaseProjectFile],
    vault_key: Option<&str>,
    missing_key: &str,
    redact: &(dyn Fn(&str) + Sync),
    note: &(dyn Fn(&str) + Sync),
) -> anyhow::Result<()> {
    let previous = recorded_project_files(worktree).await;
    if files.is_empty() && previous.is_empty() {
        return Ok(());
    }
    let real_root = tokio::fs::canonicalize(worktree).await?;
    let mut recorded: Vec<RecordedProjectFile> = Vec::new();
    for file in files {
        let key = vault_key.ok_or_else(|| anyhow!("{missing_key}"))?;
        let path = file.path.as_str();
        let target = contained_target(worktree, &real_root, path, &not_restored(path)).await?;
        let stored = ProjectVaultFileRef { project_id: &file.project_id, repo_id: &file.repo_id, path };
        let bytes = decrypt_project_vault_file(key, &file.ciphertext, stored).map_err(|_| {
            anyhow!("project file rejected: {path} could not be decrypted for this run. Rotate the vault, or remove the file and add it again in the project's Vault settings.")
        })?;
        let digest: String = Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        if digest != file.sha256 {
            bail!("project file rejected: {path} does not match what the vault recorded. Remove it and add it again in the project's Vault settings.");
        }
        for secret in project_file_secrets(path, &bytes) {
            redact(&secret);
        }
        if tracked(worktree, path).await {
            note(&format!("Left {path} as the repository has it: the file is tracked, so the vault's copy was not written"));
            continue;
        }
        write_with_mode(&target, &bytes, file.mode).await.map_err(|err| anyhow!("project file \"{path}\" could not be written: {err}"))?;
        let blob = git(worktree, &["hash-object", "--", path]).await?;
        recorded.push(RecordedProjectFile { path: path.to_owned(), blob });
    }

    for stale in previous.iter().filter(|old| !files.iter().any(|file| file.path == old.path)) {
        if tracked(worktree, &stale.path).await {
            continue;
        }
        if let Ok(target) = contained_target(worktree, &real_root, &stale.path, &not_restored(&stale.path)).await {
            let _ = tokio::fs::remove_file(&target).await;
        }
    }

    let patterns: Vec<String> = recorded.iter().map(|file| literal_exclude_pattern(&file.path)).collect();
    exclude_from_commits(worktree, &patterns).await?;
    record_project_files(worktree, &recorded).await?;
    if !recorded.is_empty() {
        let names: Vec<&str> = recorded.iter().map(|file| file.path.as_str()).collect();
        note(&format!("Restored {} project file{} from the vault: {}", names.len(), if names.len() == 1 { "" } else { "s" }, names.join(", ")));
    }
    Ok(())
}

/// Write one approved credential (`credential.file.write`) into the worktree
/// at `path`, readable only by its owner, and keep it out of commits as a
/// restored vault file is: excluded, unstaged by the platform's staging and
/// refused by [`assert_no_project_files_pushed`]. A file git tracks is never
/// written: the value would be one `git add` away from a commit. The next
/// run's restore removes it, so the write is not retained.
pub async fn write_credential_file(worktree: &Path, path: &str, bytes: &[u8]) -> anyhow::Result<()> {
    let refused = format!("the credential was not written into \"{path}\"");
    let real_root = tokio::fs::canonicalize(worktree).await.map_err(|_| anyhow!("{refused}: the run's checkout is gone."))?;
    let target = contained_target(worktree, &real_root, path, &refused).await?;
    if tracked(worktree, path).await {
        bail!("{refused}: git tracks that file, so the value would be committed. Write it into a file git does not track and take it from there.");
    }
    write_with_mode(&target, bytes, 0o600).await.map_err(|err| anyhow!("{refused}: {err}"))?;
    let blob = git(worktree, &["hash-object", "--", path]).await?;
    let mut recorded = recorded_project_files(worktree).await;
    recorded.retain(|file| file.path != path);
    recorded.push(RecordedProjectFile { path: path.to_owned(), blob });
    exclude_from_commits(worktree, &[literal_exclude_pattern(path)]).await?;
    record_project_files(worktree, &recorded).await?;
    Ok(())
}

/// One changed path of a commit, from `diff-tree --raw -z`: the path and the blob it has afterwards.
fn changed_blobs(raw: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut tokens = raw.split('\0');
    while let Some(meta) = tokens.next() {
        if !meta.starts_with(':') {
            continue;
        }
        let Some(path) = tokens.next() else { break };
        let parents = meta.chars().take_while(|ch| *ch == ':').count();
        let fields: Vec<&str> = meta[parents..].split(' ').collect();
        // `parents + 1` modes, then as many blob ids; the last is the commit's own.
        let Some(blob) = fields.get(2 * parents + 1) else { continue };
        if !blob.chars().all(|ch| ch == '0') {
            out.push((path, *blob));
        }
    }
    out
}

/// Refuse a push whose commits carry a project vault file: one that adds or
/// changes a restored path, or adds its contents under any name.
///
/// The commits checked are HEAD's that are in neither `already_there` (what
/// the destination has) nor `base_ref`. Content the base itself holds at the
/// same path is not the run's doing and is let through.
pub async fn assert_no_project_files_pushed(worktree: &Path, already_there: Option<&str>, base_ref: &str) -> anyhow::Result<()> {
    let recorded = recorded_project_files(worktree).await;
    if recorded.is_empty() {
        return Ok(());
    }
    let base = git(worktree, &["rev-parse", "-q", "--verify", &format!("{base_ref}^{{commit}}")]).await.ok();
    let mut args: Vec<&str> = vec!["rev-list", "HEAD", "--not"];
    args.extend(already_there);
    args.extend(base.as_deref());
    if args.len() == 3 {
        args.pop();
    }
    let commits = git(worktree, &args).await?;
    for commit in commits.lines().filter(|line| !line.is_empty()) {
        let raw = git(worktree, &["diff-tree", "-r", "-c", "--raw", "-z", "--no-renames", "--root", "--no-commit-id", commit]).await?;
        for (path, blob) in changed_blobs(&raw) {
            let at_path = recorded.iter().find(|file| file.path == path);
            let Some(vault) = at_path.or_else(|| recorded.iter().find(|file| file.blob == blob)) else { continue };
            if let Some(base) = base.as_deref() {
                if git(worktree, &["rev-parse", "-q", "--verify", &format!("{base}:{path}")]).await.is_ok_and(|held| held == blob) {
                    continue;
                }
            }
            let what = if at_path.is_some() {
                format!("{path}, a file restored from the project vault")
            } else {
                format!("{path}, a copy of {} from the project vault", vault.path)
            };
            bail!(
                "Commit {} adds {what}. Nothing was pushed. Take the file out of that commit (the vault restores it into every run, so it never needs committing), then run the task again.",
                &commit[..commit.len().min(12)]
            );
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use autopilot_contracts::project_vault::encrypt_project_vault_file;

    pub const PROJECT: &str = "proj_1";
    pub const REPO: &str = "repo_1";

    /// A lease file as the control plane sends it: encrypted for its own path.
    pub fn lease_file(vault_key: &str, path: &str, bytes: &[u8], mode: i64) -> LeaseProjectFile {
        let stored = ProjectVaultFileRef { project_id: PROJECT, repo_id: REPO, path };
        LeaseProjectFile {
            project_id: PROJECT.into(),
            repo_id: REPO.into(),
            path: path.into(),
            mode,
            sha256: Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect(),
            ciphertext: encrypt_project_vault_file(vault_key, bytes, stored).unwrap(),
        }
    }

    pub async fn restore(worktree: &Path, files: &[LeaseProjectFile], key: &str) -> anyhow::Result<(Vec<String>, Vec<String>)> {
        let secrets = std::sync::Mutex::new(Vec::new());
        let notes = std::sync::Mutex::new(Vec::new());
        restore_project_files(
            worktree,
            files,
            Some(key),
            "no key",
            &|secret| secrets.lock().unwrap().push(secret.to_owned()),
            &|note| notes.lock().unwrap().push(note.to_owned()),
        )
        .await?;
        Ok((secrets.into_inner().unwrap(), notes.into_inner().unwrap()))
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use crate::vault::Redactor;
    use autopilot_contracts::harness_credentials::create_vault_key;
    use autopilot_worker_kit::git::{commit_worktree_changes, stage_worktree};

    /// A repository on `main` with one commit, and a `refs/remotes/origin/main` at it.
    async fn repository(root: &Path) -> PathBuf {
        let work = root.join("work");
        tokio::fs::create_dir_all(&work).await.unwrap();
        git(&work, &["init", "-q", "-b", "main"]).await.unwrap();
        tokio::fs::write(work.join("README.md"), "hello\n").await.unwrap();
        git(&work, &["add", "."]).await.unwrap();
        git(&work, &["commit", "-q", "-m", "start"]).await.unwrap();
        git(&work, &["update-ref", "refs/remotes/origin/main", "HEAD"]).await.unwrap();
        work
    }

    const BASE: &str = "refs/remotes/origin/main";

    async fn staged(work: &Path) -> String {
        git(work, &["diff", "--cached", "--name-only"]).await.unwrap()
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn secrets_are_dotenv_values_and_whole_small_text_files() {
        let env = b"# comment\nSHORT=abc\nAPI_KEY=sk-live-1234567890\nexport TOKEN=\"quoted value here\"\nURL='https://user:pw@host/db' \nPLAIN=abcdefgh # trailing\nEMPTY=\nNOEQUALS\n";
        assert_eq!(
            project_file_secrets("apps/web/.env.local", env),
            ["sk-live-1234567890", "quoted value here", "https://user:pw@host/db", "abcdefgh"]
        );
        assert_eq!(project_file_secrets("prod.env", b"A=12345678\n"), ["12345678"]);
        let pem = b"-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\n-----END PRIVATE KEY-----\n";
        assert_eq!(project_file_secrets("certs/dev.pem", pem), [std::str::from_utf8(pem).unwrap().trim()]);
        assert!(project_file_secrets("certs/dev.p12", &[0, 159, 146, 150]).is_empty());
        assert!(project_file_secrets("big.key", &vec![b'x'; MAX_WHOLE_FILE_SECRET + 1]).is_empty());
        assert!(project_file_secrets(".npmrc", b"short").is_empty());
    }

    #[tokio::test]
    async fn files_are_written_with_their_mode_excluded_and_recorded_outside_the_checkout() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        let files = [
            lease_file(&key, ".env", b"API_KEY=sk-live-1234567890\n", 0o600),
            lease_file(&key, "apps/web/.env.local", b"URL=http://localhost\n", 0o640),
            lease_file(&key, "certs/[dev]*.p12", &[0, 159, 146, 150, 10, 255], 0o400),
        ];
        let (secrets, notes) = restore(&work, &files, &key).await.unwrap();
        assert_eq!(tokio::fs::read(work.join(".env")).await.unwrap(), b"API_KEY=sk-live-1234567890\n");
        assert_eq!(tokio::fs::read(work.join("certs/[dev]*.p12")).await.unwrap(), [0, 159, 146, 150, 10, 255]);
        #[cfg(unix)]
        {
            assert_eq!(mode_of(&work.join(".env")), 0o600);
            assert_eq!(mode_of(&work.join("apps/web/.env.local")), 0o640);
            assert_eq!(mode_of(&work.join("certs/[dev]*.p12")), 0o400);
        }
        assert_eq!(secrets, ["sk-live-1234567890", "http://localhost"]);
        assert_eq!(notes, ["Restored 3 project files from the vault: .env, apps/web/.env.local, certs/[dev]*.p12"]);
        assert!(!notes.join(" ").contains("sk-live"));

        let exclude = tokio::fs::read_to_string(work.join(".git/info/exclude")).await.unwrap();
        for pattern in ["/.env", "/apps/web/.env.local", "/certs/\\[dev\\]\\*.p12"] {
            assert!(exclude.lines().any(|line| line == pattern), "{pattern} in {exclude}");
        }
        assert_eq!(git(&work, &["status", "--porcelain"]).await.unwrap(), "");
        let recorded = recorded_project_files(&work).await;
        assert_eq!(recorded.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), [".env", "apps/web/.env.local", "certs/[dev]*.p12"]);
        assert!(work.join(".git/autopilot-project-files.json").exists());

        // A second restore rewrites the read-only file and adds nothing twice.
        restore(&work, &files, &key).await.unwrap();
        assert_eq!(tokio::fs::read_to_string(work.join(".git/info/exclude")).await.unwrap(), exclude);
    }

    #[tokio::test]
    async fn a_path_that_leaves_the_checkout_or_enters_git_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        for path in ["../outside.env", "/tmp/abs.env", ".git/config", "sub/.git/hooks/pre-commit", ".autopilot/x.env", "a/../../x"] {
            let error = restore(&work, &[lease_file(&key, path, b"A=12345678\n", 0o600)], &key).await.unwrap_err().to_string();
            assert!(error.starts_with(&format!("project file \"{path}\" was not restored: ")), "{error}");
        }
        assert!(!root.path().join("outside.env").exists());

        #[cfg(unix)]
        {
            let outside = root.path().join("outside");
            tokio::fs::create_dir_all(&outside).await.unwrap();
            std::os::unix::fs::symlink(&outside, work.join("linked")).unwrap();
            let error = restore(&work, &[lease_file(&key, "linked/.env", b"A=12345678\n", 0o600)], &key).await.unwrap_err().to_string();
            assert_eq!(error, "project file \"linked/.env\" was not restored: its path leaves the checkout.");
            assert!(!outside.join(".env").exists());

            std::os::unix::fs::symlink(outside.join("target"), work.join("link.env")).unwrap();
            let error = restore(&work, &[lease_file(&key, "link.env", b"A=12345678\n", 0o600)], &key).await.unwrap_err().to_string();
            assert_eq!(error, "project file \"link.env\" was not restored: a link or a folder is already at that path.");
            assert!(!outside.join("target").exists());
        }
        assert!(recorded_project_files(&work).await.is_empty());
    }

    #[tokio::test]
    async fn a_tracked_file_wins_over_the_vaults_copy() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        tokio::fs::write(work.join(".env"), "TRACKED=1\n").await.unwrap();
        git(&work, &["add", "-f", ".env"]).await.unwrap();
        git(&work, &["commit", "-q", "-m", "track env"]).await.unwrap();
        let key = create_vault_key().unwrap();
        let (secrets, notes) = restore(&work, &[lease_file(&key, ".env", b"API_KEY=sk-live-1234567890\n", 0o600)], &key).await.unwrap();
        assert_eq!(tokio::fs::read_to_string(work.join(".env")).await.unwrap(), "TRACKED=1\n");
        assert_eq!(notes, ["Left .env as the repository has it: the file is tracked, so the vault's copy was not written"]);
        assert_eq!(secrets, ["sk-live-1234567890"], "the value is redacted even though it was not written");
        assert!(recorded_project_files(&work).await.is_empty());
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_opened_or_does_not_match_fails_the_run() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        let file = lease_file(&key, ".env", b"API_KEY=sk-live-1234567890\n", 0o600);
        let rejected = "project file rejected: .env could not be decrypted for this run. Rotate the vault, or remove the file and add it again in the project's Vault settings.";

        // A ciphertext stored for another path, repository or project does not open here.
        let moved = LeaseProjectFile { ciphertext: lease_file(&key, ".env.local", b"API_KEY=sk-live-1234567890\n", 0o600).ciphertext, ..file.clone() };
        let other_repo = LeaseProjectFile { repo_id: "repo_2".into(), ..file.clone() };
        let other_project = LeaseProjectFile { project_id: "proj_2".into(), ..file.clone() };
        for wrong in [moved, other_repo, other_project] {
            assert_eq!(restore(&work, &[wrong], &key).await.unwrap_err().to_string(), rejected);
        }
        let other_key = create_vault_key().unwrap();
        assert_eq!(restore(&work, std::slice::from_ref(&file), &other_key).await.unwrap_err().to_string(), rejected);

        let tampered = LeaseProjectFile { sha256: "0".repeat(64), ..file.clone() };
        assert_eq!(
            restore(&work, &[tampered], &key).await.unwrap_err().to_string(),
            "project file rejected: .env does not match what the vault recorded. Remove it and add it again in the project's Vault settings."
        );

        let quiet = |_: &str| {};
        let missing = restore_project_files(&work, &[file], None, "project files unavailable: no key", &quiet, &quiet).await.unwrap_err().to_string();
        assert_eq!(missing, "project files unavailable: no key");
        assert!(!work.join(".env").exists());
    }

    #[tokio::test]
    async fn a_restored_file_is_never_staged_even_after_a_forced_add() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        restore(&work, &[lease_file(&key, ".env", b"API_KEY=sk-live-1234567890\n", 0o600)], &key).await.unwrap();
        tokio::fs::write(work.join("feature.txt"), "work\n").await.unwrap();
        stage_worktree(&work).await.unwrap();
        assert_eq!(staged(&work).await, "feature.txt");

        git(&work, &["add", "-f", ".env"]).await.unwrap();
        assert_eq!(staged(&work).await, ".env\nfeature.txt");
        let committed = commit_worktree_changes(&work, "Add the feature").await.unwrap().unwrap();
        let paths: Vec<&str> = committed.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["feature.txt"]);
        assert_eq!(git(&work, &["ls-files"]).await.unwrap(), "README.md\nfeature.txt");
        assert!(work.join(".env").exists());
    }

    #[tokio::test]
    async fn a_file_the_vault_no_longer_holds_is_removed_on_the_next_restore() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        let env = lease_file(&key, ".env", b"API_KEY=sk-live-1234567890\n", 0o600);
        let local = lease_file(&key, ".env.local", b"URL=http://localhost\n", 0o600);
        restore(&work, &[env.clone(), local], &key).await.unwrap();
        let (_, notes) = restore(&work, std::slice::from_ref(&env), &key).await.unwrap();
        assert!(work.join(".env").exists());
        assert!(!work.join(".env.local").exists());
        assert_eq!(notes, ["Restored 1 project file from the vault: .env"]);

        // With nothing left in the vault the record goes too, without a key.
        let quiet = |_: &str| {};
        restore_project_files(&work, &[], None, "no key", &quiet, &quiet).await.unwrap();
        assert!(!work.join(".env").exists());
        assert!(!work.join(".git/autopilot-project-files.json").exists());
    }

    #[tokio::test]
    async fn restored_values_are_redacted_from_what_the_run_emits() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        let pem = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBg\n-----END PRIVATE KEY-----";
        let files = [lease_file(&key, ".env", b"API_KEY=sk-live-1234567890\n", 0o600), lease_file(&key, "deploy.key", format!("{pem}\n").as_bytes(), 0o600)];
        let redactor = std::sync::Mutex::new(Redactor::default());
        let quiet = |_: &str| {};
        restore_project_files(&work, &files, Some(&key), "no key", &|secret| redactor.lock().unwrap().add(secret), &quiet).await.unwrap();
        let redactor = redactor.into_inner().unwrap();
        let event = redactor.value(serde_json::json!({ "output": format!("cat .env → API_KEY=sk-live-1234567890\n{pem}"), "nested": ["sk-live-1234567890"] }));
        let text = event.to_string();
        assert!(!text.contains("sk-live-1234567890") && !text.contains("MIIEvQIBADANBg"), "{text}");
        assert_eq!(redactor.text("summary: sk-live-1234567890"), "summary: [redacted]");
    }

    #[tokio::test]
    async fn a_push_is_refused_for_a_vault_path_or_its_contents_and_allowed_otherwise() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        let body = b"API_KEY=sk-live-1234567890\n";
        restore(&work, &[lease_file(&key, ".env", body, 0o600)], &key).await.unwrap();
        let start = git(&work, &["rev-parse", "HEAD"]).await.unwrap();

        // A clean commit passes.
        tokio::fs::write(work.join("feature.txt"), "work\n").await.unwrap();
        commit_worktree_changes(&work, "Add the feature").await.unwrap().unwrap();
        assert_no_project_files_pushed(&work, None, BASE).await.unwrap();
        let clean = git(&work, &["rev-parse", "HEAD"]).await.unwrap();

        // An agent's own commit of the vault path fails, and still does after a later commit removes it.
        git(&work, &["add", "-f", ".env"]).await.unwrap();
        git(&work, &["commit", "-q", "-m", "oops"]).await.unwrap();
        let bad = git(&work, &["rev-parse", "HEAD"]).await.unwrap();
        let error = assert_no_project_files_pushed(&work, None, BASE).await.unwrap_err().to_string();
        assert_eq!(
            error,
            format!(
                "Commit {} adds .env, a file restored from the project vault. Nothing was pushed. Take the file out of that commit (the vault restores it into every run, so it never needs committing), then run the task again.",
                &bad[..12]
            )
        );
        git(&work, &["rm", "-q", "--cached", ".env"]).await.unwrap();
        git(&work, &["commit", "-q", "-m", "remove it again"]).await.unwrap();
        assert!(assert_no_project_files_pushed(&work, None, BASE).await.is_err());
        // What the destination already has is not checked again.
        assert_no_project_files_pushed(&work, Some("HEAD"), BASE).await.unwrap();

        // The same content under another name.
        git(&work, &["reset", "-q", "--hard", &clean]).await.unwrap();
        tokio::fs::write(work.join(".env"), body).await.unwrap();
        tokio::fs::write(work.join("notes.txt"), body).await.unwrap();
        commit_worktree_changes(&work, "Add notes").await.unwrap().unwrap();
        let error = assert_no_project_files_pushed(&work, Some(&start), BASE).await.unwrap_err().to_string();
        assert!(error.contains("adds notes.txt, a copy of .env from the project vault. Nothing was pushed."), "{error}");
    }

    #[tokio::test]
    async fn content_that_arrives_from_the_base_is_not_the_runs_doing() {
        let root = tempfile::tempdir().unwrap();
        let work = repository(root.path()).await;
        let key = create_vault_key().unwrap();
        let body = b"SHARED=the-same-bytes\n";
        restore(&work, &[lease_file(&key, ".env", body, 0o600)], &key).await.unwrap();
        git(&work, &["checkout", "-q", "-b", "ws/feature"]).await.unwrap();
        tokio::fs::write(work.join("feature.txt"), "work\n").await.unwrap();
        commit_worktree_changes(&work, "Add the feature").await.unwrap().unwrap();

        // Meanwhile the base gains a file with the vault file's bytes; the run merges the base.
        git(&work, &["checkout", "-q", "main"]).await.unwrap();
        tokio::fs::write(work.join("sample.env"), body).await.unwrap();
        git(&work, &["add", "-f", "sample.env"]).await.unwrap();
        git(&work, &["commit", "-q", "-m", "base adds a sample"]).await.unwrap();
        git(&work, &["update-ref", BASE, "HEAD"]).await.unwrap();
        git(&work, &["checkout", "-q", "ws/feature"]).await.unwrap();
        git(&work, &["merge", "-q", "--no-ff", "-m", "Merge main", "main"]).await.unwrap();
        assert_no_project_files_pushed(&work, None, "refs/heads/does-not-exist").await.unwrap_err();
        assert_no_project_files_pushed(&work, None, BASE).await.unwrap();
    }

    #[test]
    fn raw_diffs_name_each_path_and_the_blob_it_ends_with() {
        let zeros = "0".repeat(40);
        let raw = format!(":000000 100644 {zeros} aaa A\0new.txt\0:100644 000000 bbb {zeros} D\0gone.txt\0::100644 100644 100644 ccc ddd eee MM\0merged.txt\0");
        assert_eq!(changed_blobs(&raw), [("new.txt", "aaa"), ("merged.txt", "eee")]);
    }
}
