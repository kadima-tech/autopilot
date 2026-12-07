//! A workstream's checkout prepared on demand for one `workspace.exec`.
//!
//! The control plane sends a `checkout` when this runtime is not the one that
//! holds the workstream's checkout. It is a checkout lease: a lease's own git
//! block (a read-only token for the control plane's git endpoint, or the forge
//! credential sealed to this runtime with no way to renew it), valid for
//! `ttlMs` and only for this request. The checkout is made by the same code a
//! lease uses (`prepare_git_worktree`), the credential is held in memory for
//! the fetch only and never reaches the command, and nothing runs unless the
//! checkout holds exactly the branch tip the control plane recorded.

use std::path::PathBuf;
use std::time::Duration;

use autopilot_contracts::git_access::open_forge_git_access;
use autopilot_contracts::worker::{ExecCheckout, WorkspaceCheckout};
use autopilot_contracts::worker_protocol::LeaseGit;
use autopilot_worker_kit::git::git;

use crate::forge_access::ForgeCredential;
use crate::workspace::{lease_forge, plural, prepare_git_worktree, GitTransport};

/// Why a checkout was not prepared, in the words the reviewer sees.
#[derive(Debug, PartialEq)]
pub struct CheckoutRefusal {
    pub state: ExecCheckout,
    pub detail: String,
}

fn refuse(state: ExecCheckout, detail: impl Into<String>) -> CheckoutRefusal {
    CheckoutRefusal { state, detail: detail.into() }
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

fn branch_of(git: &LeaseGit) -> &str {
    match git {
        LeaseGit::Forge(forge) => &forge.branch,
        LeaseGit::Mirror(mirror) => &mirror.branch,
    }
}

/// Where the branch was fetched from, for the reviewer.
fn source_of(git: &LeaseGit) -> &'static str {
    match git {
        LeaseGit::Forge(_) => "the forge",
        LeaseGit::Mirror(_) => "the control plane",
    }
}

/// What preparing failed with: a refused forge credential is named as such,
/// anything else is an error.
fn classify(err: &anyhow::Error) -> CheckoutRefusal {
    let text = format!("{err:#}");
    if text.contains("forge refused") {
        return refuse(ExecCheckout::CredentialUnavailable, format!("The forge refused the credential the control plane sealed to this computer: {text}"));
    }
    refuse(ExecCheckout::Error, format!("Could not prepare a checkout: {text}"))
}

/// Prepare the workstream's checkout at the recorded tip and return its path.
pub async fn prepare(
    config: &GitTransport,
    workstream_id: &str,
    checkout: &WorkspaceCheckout,
    secret_key: &str,
    on_progress: &(dyn Fn(&str) + Sync),
) -> Result<PathBuf, CheckoutRefusal> {
    let ttl = Duration::from_millis(u64::try_from(checkout.ttl_ms).unwrap_or(0));
    if ttl.is_zero() {
        return Err(refuse(ExecCheckout::Error, "The checkout lease had already ended when it arrived."));
    }
    let forge = lease_forge(&checkout.git);
    let access = match forge.and_then(|forge| forge.access.as_ref()) {
        Some(envelope) => match open_forge_git_access(envelope, secret_key) {
            Ok(access) => Some(access),
            Err(_) => {
                return Err(refuse(
                    ExecCheckout::CredentialUnavailable,
                    "The forge credential sealed to this computer could not be opened: its key may have changed. Approve this computer again.",
                ))
            }
        },
        None => None,
    };
    if matches!(checkout.git, LeaseGit::Forge(_)) && access.is_none() {
        return Err(refuse(ExecCheckout::CredentialUnavailable, "The control plane sent no forge credential for this checkout."));
    }
    // Never renewed: the credential is good for this lease only.
    let credential = ForgeCredential::leased(access);
    let branch = branch_of(&checkout.git).to_owned();
    on_progress(&format!("Preparing a checkout of {branch} from {}", source_of(&checkout.git)));
    let fallback = |reason: &str| on_progress(&format!("Could not reach the forge ({reason}); fetching from the control plane"));
    let prepared = tokio::time::timeout(ttl, prepare_git_worktree(config, workstream_id, &checkout.git, &checkout.base_branch, None, &credential, &fallback, on_progress)).await;
    drop(credential);
    let prepared = match prepared {
        Err(_) => return Err(refuse(ExecCheckout::Error, "Preparing the checkout took longer than its lease allows.")),
        Ok(Err(err)) => return Err(classify(&err)),
        Ok(Ok(prepared)) => prepared,
    };
    let expected = checkout.expected_head.clone().or_else(|| match &checkout.git {
        LeaseGit::Mirror(mirror) => Some(mirror.head_sha.clone()),
        LeaseGit::Forge(_) => None,
    });
    let Some(expected) = expected.filter(|sha| !sha.is_empty()) else {
        return Err(refuse(ExecCheckout::Stale, format!("Autopilot has no recorded tip for {branch}, so this checkout cannot be checked against the work under review.")));
    };
    let head = git(&prepared.path, &["rev-parse", "HEAD"]).await.unwrap_or_default();
    if head != expected {
        let why = if prepared.unpushed > 0 {
            format!(
                "This computer holds {} of an earlier run that never reached the remote, so its checkout of {branch} is at {}, not at {}, the tip Autopilot recorded.",
                plural(prepared.unpushed),
                short(&head),
                short(&expected)
            )
        } else {
            let there = prepared.forge_head.as_deref().unwrap_or(&head);
            format!(
                "{branch} on {} is at {}, but Autopilot recorded {} as the work under review.",
                source_of(&checkout.git),
                short(there),
                short(&expected)
            )
        };
        return Err(refuse(ExecCheckout::Stale, format!("{why} Nothing ran, so stale code was not tested.")));
    }
    on_progress(&format!("Prepared {branch} at {}", short(&head)));
    Ok(prepared.path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::testing::{commit, forge};
    use autopilot_contracts::git_access::{seal_forge_git_access, ForgeGitAccess};
    use autopilot_contracts::harness_credentials::SealedBoxEnvelope;
    use autopilot_contracts::worker_protocol::{LeaseGitForge, LeaseGitForgeWorkspace, LeaseGitMirror, LeaseGitMode};
    use autopilot_platform::secret_store::MemoryStore;
    use std::path::Path;

    fn forge_checkout(url: &str, expected: Option<String>, access: Option<SealedBoxEnvelope>) -> WorkspaceCheckout {
        WorkspaceCheckout {
            lease_id: "co_1".into(),
            ttl_ms: 60_000,
            base_branch: "main".into(),
            expected_head: expected.clone(),
            git: LeaseGit::Forge(LeaseGitForgeWorkspace {
                mode: LeaseGitMode::Forge,
                repo_id: "repo_1".into(),
                branch: "agent/w".into(),
                base_branch: "main".into(),
                expected_head: expected,
                forge: LeaseGitForge { url: url.into(), access, refresh_url: None },
                local_seed: None,
                keep: None,
            }),
        }
    }

    fn mirror_checkout(url: &str, recorded: &str, head: &str) -> WorkspaceCheckout {
        WorkspaceCheckout {
            lease_id: "co_1".into(),
            ttl_ms: 60_000,
            base_branch: "main".into(),
            expected_head: Some(recorded.to_owned()),
            git: LeaseGit::Mirror(LeaseGitMirror {
                mode: None,
                url: url.into(),
                repo_id: "repo_1".into(),
                branch: "agent/w".into(),
                head_sha: head.to_owned(),
                base_ref: Some("refs/heads/main".into()),
                push_ref: "refs/autopilot/verify/co_1".into(),
                token: "read-only".into(),
                forge: None,
                local_seed: None,
                keep: None,
            }),
        }
    }

    /// Push `file` to `agent/w` from a clone elsewhere, as a run on another computer did; returns the new tip.
    async fn push_from_elsewhere(root: &Path, remote: &Path, file: &str) -> String {
        let elsewhere = root.join("elsewhere");
        if !elsewhere.exists() {
            git(root, &["clone", "--quiet", &remote.display().to_string(), &elsewhere.display().to_string()]).await.unwrap();
            git(&elsewhere, &["checkout", "--quiet", "-b", "agent/w"]).await.unwrap();
        }
        commit(&elsewhere, file, file).await;
        git(&elsewhere, &["push", "--quiet", "origin", "agent/w"]).await.unwrap();
        git(&elsewhere, &["rev-parse", "HEAD"]).await.unwrap()
    }

    fn transport(root: &Path) -> GitTransport {
        GitTransport { data_dir: root.join("data"), control_base: String::new() }
    }

    #[tokio::test]
    async fn a_forge_checkout_without_a_usable_credential_is_refused_before_anything_is_fetched() {
        let root = tempfile::tempdir().unwrap();
        let config = transport(root.path());
        let refused = prepare(&config, "ws_1", &forge_checkout("https://example.invalid/r.git", Some("abc".into()), None), "", &|_| {}).await.unwrap_err();
        assert_eq!(refused.state, ExecCheckout::CredentialUnavailable);
        // Sealed to another computer's key: this one cannot open it.
        let other = crate::identity::load_or_create_runtime_identity("other", &MemoryStore::new()).unwrap();
        let mine = crate::identity::load_or_create_runtime_identity("mine", &MemoryStore::new()).unwrap();
        let sealed = seal_forge_git_access(&ForgeGitAccess { env: Default::default(), config: Vec::new() }, &other.public_key).ok();
        let unopenable = prepare(&config, "ws_1", &forge_checkout("https://example.invalid/r.git", Some("abc".into()), sealed), &mine.secret_key, &|_| {}).await.unwrap_err();
        assert_eq!(unopenable.state, ExecCheckout::CredentialUnavailable, "{unopenable:?}");
        assert!(!config.data_dir.join("worktrees").exists(), "nothing was checked out");
    }

    #[tokio::test]
    async fn a_forge_checkout_is_prepared_at_the_recorded_tip_with_the_sealed_credential() {
        let root = tempfile::tempdir().unwrap();
        let (remote, url) = forge(root.path()).await;
        let tip = push_from_elsewhere(root.path(), &remote, "feature.txt").await;
        let identity = crate::identity::load_or_create_runtime_identity("rt_b", &MemoryStore::new()).unwrap();
        let access = ForgeGitAccess { env: [("AUTOPILOT_TEST_FORGE_TOKEN".to_owned(), "fresh".to_owned())].into_iter().collect(), config: Vec::new() };
        let sealed = seal_forge_git_access(&access, &identity.public_key).ok();
        let config = transport(root.path());
        let progress = std::sync::Mutex::new(Vec::<String>::new());
        let checkout = forge_checkout(&url, Some(tip.clone()), sealed.clone());
        let path = prepare(&config, "ws_1", &checkout, &identity.secret_key, &|line| progress.lock().unwrap().push(line.to_owned())).await.unwrap();
        assert_eq!(git(&path, &["rev-parse", "HEAD"]).await.unwrap(), tip);
        assert_eq!(std::fs::read_to_string(path.join("feature.txt")).unwrap(), "feature.txt");
        let lines = progress.lock().unwrap().clone();
        assert!(lines.first().is_some_and(|line| line.starts_with("Preparing a checkout of agent/w from the forge")), "{lines:?}");
        assert!(lines.last().is_some_and(|line| line.starts_with("Prepared agent/w at")), "{lines:?}");
        // No credential is left in the checkout's configuration.
        assert!(git(&path, &["config", "--list"]).await.unwrap().lines().all(|line| !line.contains("fresh")));

        // Someone pushed after Autopilot recorded the tip: what the forge has
        // now is not the work under review, so nothing runs.
        push_from_elsewhere(root.path(), &remote, "later.txt").await;
        let refused = prepare(&config, "ws_1", &checkout, &identity.secret_key, &|_| {}).await.unwrap_err();
        assert_eq!(refused.state, ExecCheckout::Stale, "{refused:?}");
        assert!(refused.detail.contains(&tip[..7]) && refused.detail.contains("Nothing ran"), "{}", refused.detail);
    }

    #[tokio::test]
    async fn a_mirror_checkout_is_fetched_from_the_control_plane_and_checked_against_the_record() {
        let root = tempfile::tempdir().unwrap();
        let (remote, _) = forge(root.path()).await;
        let tip = push_from_elsewhere(root.path(), &remote, "feature.txt").await;
        let config = transport(root.path());
        let url = remote.display().to_string();
        let path = prepare(&config, "ws_1", &mirror_checkout(&url, &tip, &tip), "", &|_| {}).await.unwrap();
        assert_eq!(git(&path, &["rev-parse", "HEAD"]).await.unwrap(), tip);

        let later = push_from_elsewhere(root.path(), &remote, "later.txt").await;
        let refused = prepare(&config, "ws_1", &mirror_checkout(&url, &tip, &later), "", &|_| {}).await.unwrap_err();
        assert_eq!(refused.state, ExecCheckout::Stale, "{refused:?}");
    }

    #[tokio::test]
    async fn an_ended_lease_prepares_nothing() {
        let root = tempfile::tempdir().unwrap();
        let mut ended = forge_checkout("https://example.invalid/r.git", Some("abc".into()), None);
        ended.ttl_ms = 0;
        assert_eq!(prepare(&transport(root.path()), "ws_1", &ended, "", &|_| {}).await.unwrap_err().state, ExecCheckout::Error);
    }
}
