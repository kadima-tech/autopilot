//! `credential.file.write`: one credential the user approved, written into a
//! running turn's checkout.
//!
//! The value arrives sealed to this runtime's key and is opened here, in
//! memory. It is handed to the run's redactor before the file is written, so
//! nothing the run reports afterwards can carry it, and the answer names the
//! path and size only. A run this worker is not running gets nothing.

use autopilot_contracts::harness_credentials::open_sealed_value;
use autopilot_contracts::worker::{CredentialFileWrite, WorkspaceExecResult};

use crate::project_files::write_credential_file;
use crate::state::{RunCheckout, Shared};

fn answer(request: &CredentialFileWrite, ok: bool, detail: String) -> WorkspaceExecResult {
    WorkspaceExecResult { request_id: request.request_id.clone(), ok, detail, output: None, screenshot: None, checkout: None, exit_code: None }
}

/// The checkout of the run's turn in flight on this worker, if any.
fn checkout(shared: &Shared, run_id: &str) -> Option<RunCheckout> {
    shared.checkouts.lock().unwrap_or_else(|p| p.into_inner()).values().find(|checkout| checkout.run_id == run_id).cloned()
}

pub async fn handle(shared: &Shared, request: &CredentialFileWrite) -> WorkspaceExecResult {
    let Some(checkout) = checkout(shared, &request.run_id) else {
        return answer(request, false, format!("{} is not running on this computer, so nothing was written.", request.run_id));
    };
    write(&checkout, request, &shared.identity.secret_key).await
}

async fn write(checkout: &RunCheckout, request: &CredentialFileWrite, secret_key: &str) -> WorkspaceExecResult {
    let opened = open_sealed_value(&request.sealed, secret_key).ok().and_then(|bytes| String::from_utf8(bytes).ok());
    let Some(value) = opened.filter(|value| !value.is_empty()) else {
        return answer(request, false, format!("{} could not be opened on this computer; approve it for the vault again. Nothing was written.", request.credential));
    };
    // Redacted first: from here on the value can be in the checkout, and so in anything the agent prints.
    (checkout.redact)(&value);
    if value.trim() != value {
        (checkout.redact)(value.trim());
    }
    match write_credential_file(&checkout.worktree, &request.path, value.as_bytes()).await {
        Ok(()) => answer(request, true, format!("Wrote {} ({} bytes) into {}.", request.credential, value.len(), request.path)),
        Err(error) => answer(request, false, format!("{}.", autopilot_worker_kit::error_text(&error).trim_end_matches('.'))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use autopilot_contracts::harness_credentials::{seal_bytes_for_recipient, sealed_box_public_key_for};
    use autopilot_worker_kit::git::git;
    use autopilot_worker_kit::project_files::recorded_project_files;

    use crate::project_files::assert_no_project_files_pushed;
    use crate::vault::Redactor;

    const VALUE: &str = "tok_live_9f8e7d6c5b4a3210";

    fn secret_key() -> String {
        autopilot_contracts::harness_credentials::create_vault_key().unwrap()
    }

    async fn repository(root: &Path) -> std::path::PathBuf {
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["config", "user.email", "t@example.test"], &["config", "user.name", "T"]] {
            git(&work, args).await.unwrap();
        }
        std::fs::write(work.join("README.md"), "hello\n").unwrap();
        std::fs::write(work.join("secrets.enc.yaml"), "token: ENC[...]\n").unwrap();
        git(&work, &["add", "."]).await.unwrap();
        git(&work, &["commit", "-q", "-m", "base"]).await.unwrap();
        work
    }

    fn request(path: &str, secret: &str, value: &str) -> CredentialFileWrite {
        let public = sealed_box_public_key_for(secret).unwrap();
        CredentialFileWrite {
            request_id: "q1".into(),
            run_id: "run_1".into(),
            credential: "CM_IDIN_MERCHANT_TOKEN".into(),
            path: path.into(),
            sealed: seal_bytes_for_recipient(value.as_bytes(), &public, None).unwrap(),
        }
    }

    fn checkout(worktree: &Path) -> (RunCheckout, Arc<Mutex<Redactor>>) {
        let redactor = Arc::new(Mutex::new(Redactor::default()));
        let adding = redactor.clone();
        let checkout = RunCheckout { run_id: "run_1".into(), worktree: worktree.to_path_buf(), redact: Arc::new(move |secret| adding.lock().unwrap().add(secret)) };
        (checkout, redactor)
    }

    #[tokio::test]
    async fn an_approved_value_is_written_private_excluded_and_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let work = repository(dir.path()).await;
        let secret = secret_key();
        let (checkout, redactor) = checkout(&work);
        let result = write(&checkout, &request("config/idin.token", &secret, VALUE), &secret).await;
        assert!(result.ok, "{}", result.detail);
        assert!(!result.detail.contains(VALUE), "the answer never carries the value: {}", result.detail);
        assert_eq!(std::fs::read_to_string(work.join("config/idin.token")).unwrap(), VALUE);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(work.join("config/idin.token")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(recorded_project_files(&work).await.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["config/idin.token"]);
        assert_eq!(git(&work, &["status", "--porcelain"]).await.unwrap(), "", "the file is excluded from what git sees");
        let reported = redactor.lock().unwrap().text(&format!("cat config/idin.token\n{VALUE}\n"));
        assert!(!reported.contains(VALUE) && reported.contains("[redacted]"), "{reported}");

        // Forced into a commit, it is refused at push.
        git(&work, &["add", "-f", "config/idin.token"]).await.unwrap();
        git(&work, &["commit", "-q", "-m", "oops"]).await.unwrap();
        let refused = assert_no_project_files_pushed(&work, None, "main~1").await.unwrap_err().to_string();
        assert!(refused.contains("config/idin.token") && refused.contains("Nothing was pushed"), "{refused}");
    }

    #[tokio::test]
    async fn a_tracked_file_or_a_path_outside_the_checkout_gets_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let work = repository(dir.path()).await;
        let secret = secret_key();
        let (checkout, _) = checkout(&work);
        for path in ["secrets.enc.yaml", "../outside.token", ".git/hooks/pre-push"] {
            let result = write(&checkout, &request(path, &secret, VALUE), &secret).await;
            assert!(!result.ok, "{path}");
            assert!(!result.detail.contains(VALUE), "{}", result.detail);
        }
        assert_eq!(std::fs::read_to_string(work.join("secrets.enc.yaml")).unwrap(), "token: ENC[...]\n");
        assert!(!dir.path().join("outside.token").exists());
        assert!(recorded_project_files(&work).await.is_empty());
    }

    #[tokio::test]
    async fn a_value_sealed_to_another_computer_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let work = repository(dir.path()).await;
        let (checkout, _) = checkout(&work);
        let result = write(&checkout, &request("idin.token", &secret_key(), VALUE), &secret_key()).await;
        assert!(!result.ok && result.detail.contains("could not be opened"), "{}", result.detail);
        assert!(!work.join("idin.token").exists());
    }
}
