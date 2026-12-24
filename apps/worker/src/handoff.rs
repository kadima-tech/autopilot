use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail};
use autopilot_contracts::handoff::{
    open_package_with, package_digest, seal_package, HandoffAnswer, HandoffDeclined, HandoffRecipient, LeaseHandoff, RunHandoff, MAX_PACKAGE_BYTES, PACKAGE_DIGEST_HEADER, PACKAGE_KEYS_HEADER,
};
use autopilot_contracts::made_devices::{DeviceRescue, NOTHING_TO_SAVE};
use autopilot_contracts::worker::{Lease, WorkspaceExecResult};
use autopilot_worker_kit::git::{absolute_git_dir, git, snapshot};
use autopilot_worker_kit::http::client;
use autopilot_worker_kit::sessions::{is_file_name, SessionFile};
use futures::future::BoxFuture;
use futures::FutureExt as _;
use reqwest::{Response, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio::time::Instant;

use crate::opening::{self, Sealed};
use crate::state::Shared;
use crate::workspace::{base_of, control_url, is_ancestor, plural, segment, unsaved, workstream_home};
use crate::workspace_exec::answer;

const SEND_LIMIT: Duration = Duration::from_secs(10 * 60);
const FETCH_LIMIT: Duration = Duration::from_secs(3 * 60);
const DECLINE_LIMIT: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(2);
/// What sealing adds to a package.
const SEAL_BYTES: usize = 64;
const HISTORY_FILE: &str = ".autopilot/moved-conversation.txt";

/// A run whose harness is working, and that another computer may take over.
pub struct Leaving {
    worktree: PathBuf,
    asked: Mutex<Option<RunHandoff>>,
    wanted: Notify,
    sending: AtomicBool,
}

impl Leaving {
    pub fn asked(&self) -> Option<RunHandoff> {
        self.asked.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn is_asked(&self) -> bool {
        self.asked().is_some()
    }

    /// The run stays, and can be asked again.
    pub fn forget(&self) {
        *self.asked.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Returns when the harness has had its time to end the turn by itself.
    pub async fn overdue(&self) {
        loop {
            if let Some(request) = self.asked() {
                return tokio::time::sleep(Duration::from_millis(u64::try_from(request.grace_ms).unwrap_or(0))).await;
            }
            self.wanted.notified().await;
        }
    }
}

/// Keeps the run movable until it is dropped.
pub struct Movable {
    shared: Arc<Shared>,
    lease_id: String,
    pub leaving: Arc<Leaving>,
}

impl Movable {
    pub fn open(shared: &Arc<Shared>, lease_id: &str, worktree: &Path) -> Movable {
        let leaving = Arc::new(Leaving { worktree: worktree.to_path_buf(), asked: Mutex::default(), wanted: Notify::new(), sending: AtomicBool::new(false) });
        shared.movable.lock().unwrap_or_else(|p| p.into_inner()).insert(lease_id.to_owned(), leaving.clone());
        Movable { shared: shared.clone(), lease_id: lease_id.to_owned(), leaving }
    }
}

impl Drop for Movable {
    fn drop(&mut self) {
        self.shared.movable.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.lease_id);
    }
}

pub fn movable(shared: &Shared, lease_id: &str) -> Option<Arc<Leaving>> {
    shared.movable.lock().unwrap_or_else(|p| p.into_inner()).get(lease_id).cloned()
}

/// The answer to the package says whether the lease moved, so a stale lease is no reason to stop before it comes.
pub fn sending(shared: &Shared, lease_id: &str) -> bool {
    movable(shared, lease_id).is_some_and(|leaving| leaving.sending.load(Ordering::SeqCst))
}

/// A merge or rebase that is half done cannot be packed as commits and changed files.
async fn half_done(worktree: &Path) -> Option<&'static str> {
    let git_dir = absolute_git_dir(worktree).await.ok()?;
    let states = [("MERGE_HEAD", "a merge"), ("rebase-merge", "a rebase"), ("rebase-apply", "a rebase"), ("CHERRY_PICK_HEAD", "a cherry-pick"), ("REVERT_HEAD", "a revert")];
    states.into_iter().find(|(file, _)| git_dir.join(file).exists()).map(|(_, what)| what)
}

fn unfinished(what: &str) -> String {
    format!("{what} is half done in the checkout; finish or abort it first")
}

pub async fn agree(shared: &Shared, request: RunHandoff) -> WorkspaceExecResult {
    let id = request.request_id.clone();
    let Some(leaving) = movable(shared, &request.lease_id) else {
        return answer(&id, false, "the run was not in the middle of a turn", None, None);
    };
    if let Some(what) = half_done(&leaving.worktree).await {
        return answer(&id, false, unfinished(what), None, None);
    }
    shared.log(&format!("{} moves to {} when its turn ends", request.run_id, request.to));
    *leaving.asked.lock().unwrap_or_else(|p| p.into_inner()) = Some(request);
    leaving.wanted.notify_one();
    answer(&id, true, "The run hands its work over when the turn ends.", None, None)
}

/// What moves with a run.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Manifest {
    head: String,
    /// The uncommitted work, as a commit on top of `head`; `head` itself when there is none.
    snapshot: String,
    /// The checkout's path on the computer the run comes from.
    worktree: String,
    adapter: String,
    session_id: Option<String>,
    bundle_bytes: usize,
    files: Vec<PackedFile>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct PackedFile {
    path: String,
    bytes: usize,
}

struct Work {
    manifest: Manifest,
    bundle: Vec<u8>,
    session: Vec<SessionFile>,
}

const LENGTH_BYTES: usize = 8;

impl Work {
    fn size(&self) -> usize {
        self.bundle.len() + self.session.iter().map(|file| file.bytes.len()).sum::<usize>()
    }

    fn pack(mut self) -> anyhow::Result<Vec<u8>> {
        self.manifest.bundle_bytes = self.bundle.len();
        self.manifest.files = self.session.iter().map(|file| PackedFile { path: file.path.clone(), bytes: file.bytes.len() }).collect();
        let manifest = serde_json::to_vec(&self.manifest)?;
        let mut packed = Vec::with_capacity(LENGTH_BYTES + manifest.len() + self.size());
        packed.extend((manifest.len() as u64).to_be_bytes());
        packed.extend(manifest);
        packed.extend(self.bundle);
        for file in self.session {
            packed.extend(file.bytes);
        }
        Ok(packed)
    }

    fn unpack(packed: &[u8]) -> anyhow::Result<Work> {
        let mut rest = packed;
        let mut take = |count: usize| -> anyhow::Result<&[u8]> {
            let (part, after) = rest.split_at_checked(count).ok_or_else(|| anyhow!("the package is cut short"))?;
            rest = after;
            Ok(part)
        };
        let length = u64::from_be_bytes(take(LENGTH_BYTES)?.try_into()?);
        let manifest: Manifest = serde_json::from_slice(take(usize::try_from(length)?)?)?;
        let bundle = take(manifest.bundle_bytes)?.to_vec();
        let mut session = Vec::new();
        for file in &manifest.files {
            session.push(SessionFile { path: file.path.clone(), bytes: take(file.bytes)?.to_vec() });
        }
        Ok(Work { manifest, bundle, session })
    }
}

fn moved_ref(switch_id: &str) -> String {
    format!("refs/autopilot/moved/{}", segment(switch_id))
}

async fn bundle(worktree: &Path, switch_id: &str, commit: &str, base_ref: &str) -> anyhow::Result<Vec<u8>> {
    let base = git(worktree, &["merge-base", "HEAD", base_ref]).await.ok();
    if base.as_deref() == Some(commit) {
        return Ok(Vec::new());
    }
    let (name, file) = (moved_ref(switch_id), absolute_git_dir(worktree).await?.join(format!("{}.bundle", segment(switch_id))));
    git(worktree, &["update-ref", &name, commit]).await?;
    let mut args = vec!["bundle".to_owned(), "create".into(), "--quiet".into(), file.display().to_string(), name.clone()];
    args.extend(base.map(|base| format!("^{base}")));
    let made = git(worktree, &args).await;
    let _ = git(worktree, &["update-ref", "-d", &name]).await;
    let bytes = match made {
        Ok(_) => tokio::fs::read(&file).await.map_err(anyhow::Error::from),
        Err(err) => Err(err.into()),
    };
    let _ = tokio::fs::remove_file(&file).await;
    bytes
}

/// The conversation a harness can continue elsewhere.
#[derive(Default)]
pub struct Conversation {
    pub adapter: String,
    pub session_id: Option<String>,
    pub files: Vec<SessionFile>,
}

async fn pack(worktree: &Path, switch_id: &str, base_ref: &str, conversation: Conversation) -> anyhow::Result<Vec<u8>> {
    if let Some(what) = half_done(worktree).await {
        bail!(unfinished(what));
    }
    pack_as_it_is(worktree, switch_id, base_ref, conversation).await
}

async fn pack_as_it_is(worktree: &Path, switch_id: &str, base_ref: &str, conversation: Conversation) -> anyhow::Result<Vec<u8>> {
    let head = git(worktree, &["rev-parse", "HEAD"]).await?;
    let taken = snapshot(worktree).await?;
    let manifest = Manifest {
        bundle_bytes: 0,
        files: Vec::new(),
        worktree: worktree.display().to_string(),
        adapter: conversation.adapter,
        session_id: conversation.session_id,
        head,
        snapshot: taken.clone(),
    };
    let mut work = Work { manifest, bundle: bundle(worktree, switch_id, &taken, base_ref).await?, session: conversation.files };
    if work.size() > MAX_PACKAGE_BYTES {
        work.session.clear();
    }
    let packed = work.pack()?;
    if packed.len() + SEAL_BYTES > MAX_PACKAGE_BYTES {
        bail!("its unpushed work is {} MB, and at most {} MB can move; leave large files out, or push your commits first", packed.len() >> 20, MAX_PACKAGE_BYTES >> 20);
    }
    Ok(packed)
}

/// What came of handing a run over.
#[derive(Debug, PartialEq)]
pub enum Left {
    Moved,
    /// It carries on here, with everything as it was.
    Stays(String),
    /// Nobody answered, so this computer must assume it no longer holds the run.
    Unknown(String),
}

/// The run went to another computer, so this one neither pushes nor reports it.
#[derive(Debug)]
pub struct Gone(pub Left);

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Left::Unknown(why) => write!(f, "handed its work over but heard no answer: {why}"),
            _ => write!(f, "moved to another computer"),
        }
    }
}

impl std::error::Error for Gone {}

/// A sealed package, ready to send.
struct Parcel {
    keys: String,
    digest: String,
    bytes: Vec<u8>,
}

impl Parcel {
    fn seal(switch_id: &str, packed: &[u8], recipients: &[HandoffRecipient]) -> Result<Parcel, String> {
        let sealed = seal_package(switch_id, packed, recipients)?;
        Ok(Parcel { keys: serde_json::to_string(&sealed.keys).map_err(|err| err.to_string())?, digest: package_digest(&sealed.bytes), bytes: sealed.bytes })
    }
}

struct Endpoint<'a> {
    shared: &'a Shared,
    url: String,
    token: String,
}

impl<'a> Endpoint<'a> {
    fn of(shared: &'a Shared, lease: &Lease, path: &str) -> anyhow::Result<Endpoint<'a>> {
        let token = lease.tools.as_ref().and_then(Option::as_ref).map(|tools| tools.token.clone()).ok_or_else(|| anyhow!("the run has no token for the control plane"))?;
        Ok(Endpoint { shared, url: control_url(&shared.git.control_base, path), token })
    }

    /// Sends until `read` takes the answer; the control plane may be restarting. Gives the last problem otherwise.
    async fn until<T>(
        &self,
        limit: Duration,
        request: impl Fn() -> reqwest::RequestBuilder,
        read: impl Fn(Response) -> BoxFuture<'static, Result<T, String>>,
    ) -> Result<T, String> {
        let until = Instant::now() + limit;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let problem = match request().bearer_auth(&self.token).timeout(left.max(RETRY)).send().await {
                Ok(response) => match read(response).await {
                    Ok(read) => return Ok(read),
                    Err(problem) => problem,
                },
                Err(err) => format!("could not reach the control plane: {}", err.without_url()),
            };
            if self.shared.is_stopping() || Instant::now() + RETRY >= until {
                return Err(problem);
            }
            tokio::time::sleep(RETRY).await;
        }
    }
}

impl Endpoint<'_> {
    async fn send(&self, parcel: &Parcel) -> Result<Left, String> {
        let put = || client().put(&self.url).header(PACKAGE_KEYS_HEADER, &parcel.keys).header(PACKAGE_DIGEST_HEADER, &parcel.digest).body(parcel.bytes.clone());
        self.until(SEND_LIMIT, put, |response| what_came_of_it(response).boxed()).await
    }
}

async fn what_came_of_it(response: Response) -> Result<Left, String> {
    match response.status() {
        StatusCode::OK => {
            let answer: HandoffAnswer = response.json().await.map_err(|err| err.without_url().to_string())?;
            match answer.moved {
                Some(true) => Ok(Left::Moved),
                Some(false) => Ok(Left::Stays(answer.reason.unwrap_or_default())),
                None => Err("the control plane is still moving the run".to_owned()),
            }
        }
        StatusCode::UNAUTHORIZED | StatusCode::PAYLOAD_TOO_LARGE => Ok(Left::Stays(refusal(response).await)),
        _ => Err(refusal(response).await),
    }
}

async fn succeeded(response: Response) -> Result<Response, String> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(refusal(response).await)
    }
}

async fn download(response: Response, sha256: String) -> Result<Vec<u8>, String> {
    let bytes = succeeded(response).await?.bytes().await.map_err(|err| err.without_url().to_string())?;
    if package_digest(&bytes) == sha256 {
        Ok(bytes.into())
    } else {
        Err("the package does not match its digest".into())
    }
}

async fn refusal(response: Response) -> String {
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or_default();
    body.get("error").and_then(serde_json::Value::as_str).map(str::to_owned).unwrap_or_else(|| format!("the control plane answered {status}"))
}

/// Saves what a made device still holds for a workstream, before it is destroyed.
pub async fn rescue(shared: &Shared, ask: DeviceRescue) -> WorkspaceExecResult {
    let saved = async {
        let worktree = workstream_home(&shared.git, &ask.workstream_id);
        if !unsaved(&worktree, &ask.workstream_id).await? {
            return Ok(NOTHING_TO_SAVE.to_owned());
        }
        let packed = pack_as_it_is(&worktree, &ask.switch_id, &base_of(&ask.workstream_id), Conversation::default()).await?;
        let parcel = Parcel::seal(&ask.switch_id, &packed, &ask.recipients).map_err(anyhow::Error::msg)?;
        let endpoint = Endpoint { shared, url: control_url(&shared.git.control_base, &ask.package_url), token: ask.token.clone() };
        match endpoint.send(&parcel).await {
            Ok(Left::Moved) => Ok("its work is saved".to_owned()),
            Ok(Left::Stays(problem) | Left::Unknown(problem)) | Err(problem) => Err(anyhow!(problem)),
        }
    };
    match saved.await {
        Ok(detail) => answer(&ask.request_id, true, detail, None, None),
        Err(err) => answer(&ask.request_id, false, format!("{err:#}"), None, None),
    }
}

/// Packs the run's work, sends it, and hears whether the run moved.
pub async fn leave(shared: &Shared, lease: &Lease, leaving: &Leaving, request: &RunHandoff, base_ref: &str, conversation: Conversation) -> Left {
    let endpoint = match Endpoint::of(shared, lease, &request.package_url) {
        Ok(endpoint) => endpoint,
        Err(err) => return Left::Stays(err.to_string()),
    };
    let sealed = match pack(&leaving.worktree, &request.switch_id, base_ref, conversation).await {
        Ok(packed) => Parcel::seal(&request.switch_id, &packed, &request.recipients),
        Err(err) => Err(format!("{err:#}")),
    };
    let parcel = match sealed {
        Ok(parcel) => parcel,
        Err(reason) => {
            decline(&endpoint, &reason).await;
            return Left::Stays(reason);
        }
    };
    leaving.sending.store(true, Ordering::SeqCst);
    let left = endpoint.send(&parcel).await.unwrap_or_else(Left::Unknown);
    if matches!(left, Left::Stays(_)) {
        leaving.sending.store(false, Ordering::SeqCst);
    }
    left
}

async fn decline(endpoint: &Endpoint<'_>, reason: &str) {
    let body = serde_json::json!(HandoffDeclined { reason: reason.to_owned() });
    let told = endpoint.until(DECLINE_LIMIT, || client().delete(&endpoint.url).json(&body), |response| succeeded(response).boxed());
    if let Err(problem) = told.await {
        endpoint.shared.log(&format!("could not say that the run stays here: {problem}"));
    }
}

pub fn stayed_note(to: &str, reason: &str) -> String {
    format!("The run did not move to {to}: {reason}. You are still on the same computer, and the checkout is as you left it. Carry on from where you stopped.")
}

/// Work that came from another computer and is in the checkout now.
pub struct Landed {
    pub switch_id: String,
    pub adapter: String,
    pub session_id: Option<String>,
    pub from_worktree: String,
    pub session: Vec<SessionFile>,
    pub note: String,
    /// What was restored, for the person who follows the run.
    pub line: String,
}

/// Downloads the work of a run that moved here and restores it on top of the prepared checkout.
pub async fn land(shared: &Shared, lease: &Lease, handoff: &LeaseHandoff, worktree: &Path) -> anyhow::Result<Landed> {
    let restored = async {
        let endpoint = Endpoint::of(shared, lease, &handoff.package_url)?;
        let sealed = endpoint
            .until(FETCH_LIMIT, || client().get(&endpoint.url), |response| download(response, handoff.sha256.clone()).boxed())
            .await
            .map_err(anyhow::Error::msg)?;
        let key = opening::open(shared, Sealed::PackageKey(handoff.key.clone())).await?;
        let packed = open_package_with(&handoff.switch_id, &sealed, &key).map_err(anyhow::Error::msg)?;
        let work = Work::unpack(&packed)?;
        let state = restore(worktree, &handoff.switch_id, &work).await?;
        anyhow::Ok((work, state))
    };
    let (work, state) = restored
        .await
        .map_err(|err| anyhow!("Could not restore the work this run brought from {}: {err:#}. Nothing is lost: Autopilot keeps it for 7 days, and the next run of this workstream restores it.", handoff.from))?;
    let history = worktree.join(HISTORY_FILE);
    if let Some(dir) = history.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    tokio::fs::write(&history, &handoff.history).await?;
    let manifest = work.manifest;
    Ok(Landed {
        note: arrived_note(handoff, &shared.name, &manifest.worktree, worktree, &state),
        line: format!("Restored the work from {}: {}", handoff.from, state.line),
        switch_id: handoff.switch_id.clone(),
        adapter: manifest.adapter,
        session_id: manifest.session_id.filter(|id| is_file_name(id)),
        from_worktree: manifest.worktree,
        session: work.session,
    })
}

struct Restored {
    line: String,
    /// The commit that holds uncommitted work that did not apply.
    aside: Option<String>,
}

fn arrived_note(handoff: &LeaseHandoff, here: &str, old: &str, new: &Path, state: &Restored) -> String {
    let why = if handoff.why.is_empty() { format!("it needs {}", handoff.needs) } else { handoff.why.clone() };
    let mut note = format!(
        "This run moved here: it continues on {here} instead of {}, because {why}. The checkout is now {} (it was {old}), with your commits and uncommitted changes. Ignored files, installed dependencies, builds and running servers did not come along, so set up again what you need. If you do not remember the work, what was said is in {HISTORY_FILE}. Carry on from where you stopped.",
        handoff.from,
        new.display(),
    );
    if let Some(commit) = &state.aside {
        note.push_str(&format!(" The branch moved on in the meantime and your uncommitted changes did not apply to it: they are in commit {commit}."));
    }
    note
}

/// Puts the moved commits and uncommitted work in the checkout. Doing it twice changes nothing.
async fn restore(worktree: &Path, switch_id: &str, work: &Work) -> anyhow::Result<Restored> {
    let Manifest { head, snapshot, .. } = &work.manifest;
    if !work.bundle.is_empty() {
        let (name, file) = (moved_ref(switch_id), absolute_git_dir(worktree).await?.join(format!("{}.bundle", segment(switch_id))));
        tokio::fs::write(&file, &work.bundle).await?;
        let fetched = git(worktree, &["fetch", "--quiet", "--no-tags", &file.display().to_string(), &format!("+{name}:{name}")]).await;
        let _ = tokio::fs::remove_file(&file).await;
        fetched?;
    }
    let here = git(worktree, &["rev-parse", "HEAD"]).await?;
    let uncommitted = head != snapshot;
    let mut aside = None;
    if &here != head && is_ancestor(worktree, head, &here).await {
        if uncommitted && git(worktree, &["cherry-pick", "--no-commit", snapshot]).await.is_err() {
            let _ = git(worktree, &["cherry-pick", "--quit"]).await;
            git(worktree, &["reset", "--quiet", "--hard", &here]).await?;
            git(worktree, &["update-ref", &format!("refs/autopilot/unpushed/{}", segment(switch_id)), snapshot]).await?;
            aside = Some(snapshot.clone());
        }
        git(worktree, &["reset", "--quiet"]).await?;
    } else {
        if !is_ancestor(worktree, &here, head).await {
            git(worktree, &["update-ref", &format!("refs/autopilot/before-move/{}", segment(switch_id)), &here]).await?;
        }
        git(worktree, &["reset", "--quiet", "--hard", snapshot]).await?;
        git(worktree, &["reset", "--quiet", head]).await?;
    }
    let _ = git(worktree, &["update-ref", "-d", &moved_ref(switch_id)]).await;
    let commits = git(worktree, &["rev-list", "--count", &format!("{here}..{head}")]).await?.parse::<usize>().unwrap_or(0);
    let changes = match (uncommitted, &aside) {
        (false, _) => "no uncommitted changes",
        (true, None) => "its uncommitted changes",
        (true, Some(_)) => "its uncommitted changes, kept in a commit because the branch has moved on",
    };
    Ok(Restored { line: format!("{} and {changes}", plural(commits)), aside })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::testing::{commit, forge};

    async fn clone(root: &Path, url: &str, name: &str) -> PathBuf {
        let path = root.join(name);
        git(root, &["clone", "-q", url, &path.display().to_string()]).await.unwrap();
        path
    }

    fn write(worktree: &Path, file: &str, body: &str) {
        std::fs::write(worktree.join(file), body).unwrap();
    }

    fn read(worktree: &Path, file: &str) -> Option<String> {
        std::fs::read_to_string(worktree.join(file)).ok()
    }

    async fn packed(worktree: &Path) -> Work {
        let conversation = Conversation { adapter: "a".into(), session_id: Some("s-1".into()), files: vec![SessionFile { path: "s.jsonl".into(), bytes: b"talk".to_vec() }] };
        Work::unpack(&pack(worktree, "switch_1", "refs/remotes/origin/main", conversation).await.unwrap()).unwrap()
    }

    async fn head(worktree: &Path) -> String {
        git(worktree, &["rev-parse", "HEAD"]).await.unwrap()
    }

    #[tokio::test]
    async fn commits_and_uncommitted_work_arrive_as_they_were_and_ignored_files_do_not() {
        let root = tempfile::tempdir().unwrap();
        let (_, url) = forge(root.path()).await;
        let (old, new) = (clone(root.path(), &url, "old").await, clone(root.path(), &url, "new").await);
        commit(&old, ".gitignore", "ignored.txt\n").await;
        commit(&old, "done.txt", "done\n").await;
        write(&old, "README.md", "changed\n");
        write(&old, "new.txt", "new\n");
        write(&old, "ignored.txt", "secret\n");
        std::fs::remove_file(old.join("done.txt")).unwrap();
        let status = git(&old, &["status", "--porcelain"]).await.unwrap();

        let work = packed(&old).await;
        assert_eq!((work.manifest.session_id.as_deref(), work.session[0].bytes.as_slice()), (Some("s-1"), b"talk".as_slice()));
        assert_eq!(git(&old, &["status", "--porcelain"]).await.unwrap(), status, "packing changes nothing");
        for _ in 0..2 {
            let restored = restore(&new, "switch_1", &work).await.unwrap();
            assert!(restored.aside.is_none() && restored.line.ends_with("its uncommitted changes"), "{}", restored.line);
            assert_eq!(head(&new).await, head(&old).await);
            assert_eq!(git(&new, &["status", "--porcelain"]).await.unwrap(), status);
            assert_eq!(read(&new, "README.md").as_deref(), Some("changed\n"));
            assert_eq!(read(&new, "ignored.txt"), None);
        }
        assert!(git(&new, &["for-each-ref", "refs/autopilot"]).await.unwrap().is_empty(), "nothing is left behind");
    }

    #[tokio::test]
    async fn a_run_that_changed_nothing_moves_without_commits() {
        let root = tempfile::tempdir().unwrap();
        let (_, url) = forge(root.path()).await;
        let (old, new) = (clone(root.path(), &url, "old").await, clone(root.path(), &url, "new").await);
        let work = packed(&old).await;
        assert!(work.bundle.is_empty());
        assert_eq!(restore(&new, "switch_1", &work).await.unwrap().line, "0 commits and no uncommitted changes");
    }

    #[tokio::test]
    async fn uncommitted_work_lands_on_a_branch_that_moved_on_or_is_kept_beside_it() {
        let root = tempfile::tempdir().unwrap();
        let (_, url) = forge(root.path()).await;
        let old = clone(root.path(), &url, "old").await;
        write(&old, "README.md", "mine\n");
        let work = packed(&old).await;

        let apart = clone(root.path(), &url, "apart").await;
        commit(&apart, "other.txt", "other\n").await;
        let there = head(&apart).await;
        assert!(restore(&apart, "switch_1", &work).await.unwrap().aside.is_none());
        assert_eq!((head(&apart).await, read(&apart, "README.md").as_deref()), (there, Some("mine\n")));

        let landed = clone(root.path(), &url, "landed").await;
        commit(&landed, "README.md", "mine\n").await;
        assert!(restore(&landed, "switch_1", &work).await.unwrap().aside.is_none(), "work that was committed since is not a conflict");
        assert!(git(&landed, &["status", "--porcelain"]).await.unwrap().is_empty());

        let clash = clone(root.path(), &url, "clash").await;
        commit(&clash, "README.md", "theirs\n").await;
        let kept = restore(&clash, "switch_1", &work).await.unwrap().aside.expect("the change does not apply");
        assert_eq!(read(&clash, "README.md").as_deref(), Some("theirs\n"));
        assert_eq!(git(&clash, &["show", &format!("{kept}:README.md")]).await.unwrap(), "mine");
        assert!(git(&clash, &["status", "--porcelain"]).await.unwrap().is_empty());
        assert!(half_done(&clash).await.is_none());
    }

    #[tokio::test]
    async fn commits_that_diverged_replace_the_checkout_and_leave_a_way_back() {
        let root = tempfile::tempdir().unwrap();
        let (_, url) = forge(root.path()).await;
        let (old, new) = (clone(root.path(), &url, "old").await, clone(root.path(), &url, "new").await);
        commit(&old, "mine.txt", "mine\n").await;
        commit(&new, "theirs.txt", "theirs\n").await;
        let theirs = head(&new).await;
        restore(&new, "switch_1", &packed(&old).await).await.unwrap();
        assert_eq!(head(&new).await, head(&old).await);
        assert_eq!(git(&new, &["rev-parse", "refs/autopilot/before-move/switch_1"]).await.unwrap(), theirs);
    }

    #[tokio::test]
    async fn a_half_done_merge_keeps_the_run_where_it_is() {
        let root = tempfile::tempdir().unwrap();
        let (_, url) = forge(root.path()).await;
        let old = clone(root.path(), &url, "old").await;
        std::fs::write(absolute_git_dir(&old).await.unwrap().join("MERGE_HEAD"), head(&old).await).unwrap();
        let conversation = Conversation { adapter: "a".into(), session_id: None, files: Vec::new() };
        let refused = pack(&old, "switch_1", "refs/remotes/origin/main", conversation).await.unwrap_err();
        assert!(refused.to_string().contains("a merge is half done"), "{refused}");
    }

    #[test]
    fn a_package_that_was_cut_is_refused() {
        let work = Work { manifest: Manifest::default(), bundle: vec![1; 10], session: vec![SessionFile { path: "a".into(), bytes: vec![2; 10] }] };
        let packed = work.pack().unwrap();
        assert!(Work::unpack(&packed).is_ok());
        for length in [0, 4, 20, packed.len() - 1] {
            assert!(Work::unpack(&packed[..length]).is_err(), "{length}");
        }
    }
}
