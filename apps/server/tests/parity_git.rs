//! The git-backed routes against real repositories in a throwaway `DATA_DIR`:
//! the diff routes answer as recorded (`git-diffs`, under both worker hubs),
//! including the mirror writes a read makes first, and git's smart HTTP
//! (`/api/git`) gives the same clone, fetch and push outcomes and leaves the
//! same refs and lease rows (`git-transport`). In a verifying run each answer
//! must also come from the side that owns it: Rust, or the TypeScript handler
//! a request is forwarded to. A mirror write waits for the mirror's advisory
//! lock in both processes (`mirror_writes_wait_for_the_advisory_lock`).

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};

use support::parity::{rows_json, Check, Mode};
use autopilot_server::domain::repo_manager::with_mirror_lock;
use support::{start_with, Database, Server, Side, TOKEN};

const RUST: &str = "rust";
const TS: &str = "typescript";

fn git_command(cwd: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Parity")
        .env("GIT_AUTHOR_EMAIL", "parity@example.com")
        .env("GIT_COMMITTER_NAME", "Parity")
        .env("GIT_COMMITTER_EMAIL", "parity@example.com")
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn git(cwd: &Path, args: &[&str]) -> String {
    let output = git_command(cwd, args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn commit(repo: &Path, file: &str, text: &str, message: &str) -> String {
    write(&repo.join(file), text);
    git(repo, &["add", file]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

/// What `ensureMirrorConfig` leaves, so the mirror is answered without a write.
fn configure_mirror(mirror: &Path) {
    git(mirror, &["config", "--replace-all", "remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"]);
    for (key, value) in [
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
        ("pack.threads", "1"),
        ("pack.windowMemory", "64m"),
        ("pack.deltaCacheSize", "32m"),
        ("core.packedGitLimit", "128m"),
        ("core.packedGitWindowSize", "16m"),
        ("core.deltaBaseCacheLimit", "32m"),
    ] {
        git(mirror, &["config", key, value]);
    }
}

struct Repos {
    source: PathBuf,
    base: String,
    mirror: PathBuf,
}

/// main (one commit); ws/feature two ahead; release containing ws/merged and one more; secret/other.
fn build_repos(root: &Path, data_dir: &Path) -> Repos {
    let source = root.join("source");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    let base = commit(&source, "a.txt", "a\n", "base");
    git(&source, &["branch", "secret/other"]);
    git(&source, &["checkout", "-q", "-b", "ws/feature"]);
    commit(&source, "b.txt", "b\n", "add b");
    commit(&source, "a.txt", "a\nmore\n", "change a");
    git(&source, &["checkout", "-q", "-b", "ws/merged", "main"]);
    commit(&source, "m.txt", "m\n", "merged work");
    git(&source, &["checkout", "-q", "-b", "release"]);
    commit(&source, "r.txt", "r\n", "after the merge");
    git(&source, &["checkout", "-q", "main"]);

    let repos = data_dir.join("repos");
    std::fs::create_dir_all(&repos).unwrap();
    for name in ["repo_m", "repo_c", "repo_s"] {
        git(&repos, &["clone", "-q", "--bare", source.to_str().unwrap(), &format!("{name}.git")]);
    }
    let mirror = repos.join("repo_m.git");
    configure_mirror(&mirror);
    configure_mirror(&repos.join("repo_s.git"));

    let home = data_dir.join("worktrees/ws_home/home");
    std::fs::create_dir_all(home.parent().unwrap()).unwrap();
    git(&mirror, &["worktree", "add", "-q", home.to_str().unwrap(), "ws/feature"]);
    write(&home.join("b.txt"), "b\nuncommitted\n");

    let external = root.join("external");
    git(root, &["clone", "-q", source.to_str().unwrap(), external.to_str().unwrap()]);
    git(&external, &["checkout", "-q", "ws/feature"]);
    write(&external.join("c.txt"), "untracked files are not in a diff\n");
    write(&external.join("a.txt"), "a\nmore\nuncommitted\n");
    Repos { source, base, mirror }
}

/// Paths and the server's port differ between runs; what they name does not.
fn mask(value: Value, replacements: &[(&str, &str)]) -> Value {
    match value {
        Value::String(mut text) => {
            for (from, to) in replacements {
                text = text.replace(from, to);
            }
            Value::String(text)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(|item| mask(item, replacements)).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(key, value)| (key, mask(value, replacements))).collect()),
        other => other,
    }
}

async fn get(server: &Server, side: Side, path: &str, bearer: Option<&str>) -> (u16, Value, String) {
    let mut request = server.http.get(format!("{}{path}", server.base));
    if let Some(bearer) = bearer {
        request = request.bearer_auth(bearer);
    }
    if side == Side::TypeScript {
        request = request.header("x-autopilot-legacy", "1");
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let served = response.headers().get("x-autopilot-served-by").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)), served)
}

/// Steps of one group, each checked against the recording and, when verifying, against the side that must answer it.
struct Steps<'a> {
    check: Check<'a>,
    masks: Vec<(String, String)>,
    served: Vec<String>,
}

impl<'a> Steps<'a> {
    fn masked(&self, value: Value) -> Value {
        let masks: Vec<(&str, &str)> = self.masks.iter().map(|(from, to)| (from.as_str(), to.as_str())).collect();
        mask(value, &masks)
    }

    fn observe(&mut self, step: &str, (status, value): (u16, Value), served: &str, owner: &str) {
        let value = self.masked(value);
        self.check.observe(step, None, (status, value));
        if self.check.mode == Mode::Verify && served != owner {
            self.served.push(format!("{step}: answered by {served:?}, owned by {owner}"));
        }
    }

    async fn read(&mut self, path: &str, owner: &str) {
        let (status, value, served) = get(self.check.server, self.check.side(), path, Some(TOKEN)).await;
        self.observe(&format!("GET {path}"), (status, value), &served, owner);
    }

    fn finish(self) -> Vec<String> {
        let mut failures = self.check.finish();
        failures.extend(self.served);
        failures
    }
}

async fn seed(db: &sqlx::PgPool, data_dir: &Path, root: &Path, repos: &Repos) {
    let mirror = |name: &str| data_dir.join(format!("repos/{name}.git")).to_string_lossy().into_owned();
    let external = root.join("external").to_string_lossy().into_owned();
    sqlx::query("insert into projects (id, name, slug) values ('proj_git', 'Git', 'git')").execute(db).await.unwrap();
    for (id, mirror_path, source_path) in [
        ("repo_m", mirror("repo_m"), None),
        ("repo_c", mirror("repo_c"), None),
        ("repo_s", mirror("repo_s"), Some(repos.source.to_string_lossy().into_owned())),
        ("repo_x", mirror("repo_x"), None),
    ] {
        sqlx::query("insert into repos (id, project_id, name, mirror_path, source_path) values ($1, 'proj_git', $1, $2, $3)")
            .bind(id)
            .bind(mirror_path)
            .bind(source_path)
            .execute(db)
            .await
            .unwrap();
    }
    // A remote with no mirror yet: the first read clones it.
    sqlx::query("insert into repos (id, project_id, name, mirror_path, remote_url) values ('repo_r', 'proj_git', 'repo_r', $1, $2)")
        .bind(mirror("repo_r"))
        .bind(repos.source.to_string_lossy().into_owned())
        .execute(db)
        .await
        .unwrap();
    // id, repo, branch, base, status, repo_ready, mode, external, fork point
    type Ws<'a> = (&'a str, Option<&'a str>, &'a str, &'a str, &'a str, bool, Option<&'a str>, Option<&'a str>, Option<&'a str>);
    let workstreams: [Ws; 19] = [
        ("ws_feature", Some("repo_m"), "ws/feature", "main", "queued", true, None, None, None),
        ("ws_nobranch", Some("repo_m"), "", "main", "queued", true, None, None, None),
        ("ws_missing", Some("repo_m"), "ws/missing", "main", "queued", true, None, None, None),
        ("ws_nobase", Some("repo_m"), "ws/feature", "nope", "queued", true, None, None, None),
        ("ws_merged_open", Some("repo_m"), "ws/merged", "release", "queued", true, None, None, None),
        ("ws_merged_fork", Some("repo_m"), "ws/merged", "release", "done", true, None, None, Some(repos.base.as_str())),
        ("ws_merged_nofork", Some("repo_m"), "ws/merged", "release", "done", true, None, None, None),
        ("ws_unready", Some("repo_m"), "ws/feature", "main", "queued", false, None, None, None),
        ("ws_norepo", None, "ws/feature", "main", "queued", true, None, None, None),
        ("ws_forge", Some("repo_m"), "ws/feature", "main", "queued", true, Some("forge"), None, None),
        ("ws_home", Some("repo_m"), "ws/feature", "main", "queued", true, None, None, None),
        ("ws_external", Some("repo_m"), "ws/feature", "main", "queued", true, None, Some(external.as_str()), None),
        ("ws_external_nobase", Some("repo_m"), "ws/feature", "nope", "queued", true, None, Some(external.as_str()), None),
        ("ws_stale_config", Some("repo_c"), "ws/feature", "main", "queued", true, None, None, None),
        ("ws_source", Some("repo_s"), "ws/feature", "main", "queued", true, None, None, None),
        ("ws_absent", Some("repo_x"), "ws/feature", "main", "queued", true, None, None, None),
        ("ws_tracking", Some("repo_m"), "ws/feature", "tracked", "queued", true, None, None, None),
        ("ws_clone", Some("repo_r"), "ws/feature", "main", "queued", true, None, None, None),
        ("ws_late", Some("repo_r"), "ws/late", "later-base", "queued", true, None, None, None),
    ];
    for (id, repo, branch, base, status, ready, mode, external, fork) in workstreams {
        sqlx::query(
            "insert into workstreams (id, project_id, title, repo_id, branch, base_branch, status, repo_ready, workspace_mode, external_path, branch_base_sha)
             values ($1, 'proj_git', $1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(id)
        .bind(repo)
        .bind(branch)
        .bind(base)
        .bind(status)
        .bind(ready)
        .bind(mode)
        .bind(external)
        .bind(fork)
        .execute(db)
        .await
        .unwrap();
        sqlx::query("insert into tasks (id, workstream_id, title) values ($1, $2, 'Task')")
            .bind(format!("task_{id}"))
            .bind(id)
            .execute(db)
            .await
            .unwrap();
    }
    git(&repos.mirror, &["update-ref", "refs/remotes/origin/tracked", "main"]);
    for (id, ws, base, branch) in [
        ("run_ok", "ws_feature", Some(repos.base.as_str()), Some("ws/feature")),
        ("run_nohead", "ws_feature", Some(repos.base.as_str()), Some("ws/gone")),
        ("run_badbase", "ws_feature", Some("nope"), Some("ws/feature")),
        ("run_nullbase", "ws_feature", None, None),
        ("run_norepo", "ws_norepo", None, None),
        ("run_forge", "ws_forge", None, None),
        ("run_exp", "ws_feature", None, None),
    ] {
        sqlx::query(
            "insert into runs (id, task_id, workstream_id, adapter, status, base_sha, branch) values ($1, $2, $3, 'scripted', 'running', $4, $5)",
        )
        .bind(id)
        .bind(format!("task_{ws}"))
        .bind(ws)
        .bind(base)
        .bind(branch)
        .execute(db)
        .await
        .unwrap();
    }
}

async fn diffs(server: &Server, source: &Path, masks: Vec<(String, String)>) -> Vec<String> {
    let mut steps = Steps { check: Check::new(server, "git-diffs"), masks, served: Vec::new() };
    for (id, owner) in [
        ("ws_feature", RUST),
        ("ws_nobranch", RUST),
        ("ws_missing", RUST),
        ("ws_nobase", RUST),
        ("ws_tracking", RUST),
        ("ws_merged_open", RUST),
        ("ws_merged_fork", RUST),
        ("ws_merged_nofork", RUST),
        ("ws_unready", RUST),
        ("ws_norepo", RUST),
        ("ws_forge", TS),
        ("ws_home", RUST),
        ("ws_external", RUST),
        ("ws_external_nobase", RUST),
        // The first read rewrites the mirror's config; the second finds it current.
        ("ws_stale_config", RUST),
        ("ws_stale_config", RUST),
        ("ws_source", RUST),
        ("ws_absent", RUST),
        ("ws_unknown", RUST),
        ("ws_clone", RUST),
    ] {
        steps.read(&format!("/api/workstreams/{id}/diff"), owner).await;
    }
    // Made after the clone, so the next read fetches the branch and its base from the remote.
    git(source, &["checkout", "-q", "-b", "later-base", "main"]);
    commit(source, "l.txt", "l\n", "a later base");
    git(source, &["checkout", "-q", "-b", "ws/late"]);
    commit(source, "late.txt", "late\n", "late work");
    git(source, &["checkout", "-q", "main"]);
    steps.read("/api/workstreams/ws_late/diff", RUST).await;
    for (id, owner) in [
        ("run_ok", RUST),
        ("run_nohead", RUST),
        ("run_badbase", RUST),
        ("run_nullbase", RUST),
        ("run_norepo", RUST),
        ("run_forge", TS),
        ("run_unknown", RUST),
    ] {
        steps.read(&format!("/api/runs/{id}/diff"), owner).await;
    }
    steps.finish()
}

/// Lines of git's stderr that say what happened, without progress output.
fn outcome_lines(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("fatal:") || line.starts_with("error:") || line.starts_with("remote: autopilot") || line.starts_with("! ["))
        .map(str::to_string)
        .collect()
}

struct Client<'a> {
    server: &'a Server,
    side: Side,
    work: PathBuf,
}

impl Client<'_> {
    /// One git command against the endpoint with a token (a Basic password, as credential helpers send it).
    fn run(&self, token: Option<&str>, args: &[&str]) -> Value {
        let mut command = git_command(&self.work, &["-c", "credential.helper=", "-c", "protocol.version=2"]);
        if self.side == Side::TypeScript {
            command.args(["-c", "http.extraHeader=x-autopilot-legacy: 1"]);
        }
        let url = match token {
            Some(token) => self.server.base.replacen("http://", &format!("http://worker:{token}@"), 1),
            None => self.server.base.clone(),
        };
        let args: Vec<String> = args.iter().map(|arg| arg.replace("<server>", &url)).collect();
        let output = command.args(&args).output().unwrap();
        json!({ "ok": output.status.success(), "said": outcome_lines(&String::from_utf8_lossy(&output.stderr)) })
    }
}

async fn transport(server: &Server, db: &sqlx::PgPool, repos: &Repos, root: &Path, masks: Vec<(String, String)>) -> Vec<String> {
    let mut steps = Steps { check: Check::new(server, "git-transport"), masks, served: Vec::new() };
    let side = steps.check.side();
    for (id, run, repo, token, status, expires) in [
        ("lease_ok", "run_ok", "repo_m", "tok-valid", "active", "1 hour"),
        ("lease_exp", "run_exp", "repo_m", "tok-expired", "active", "-1 hour"),
        ("lease_done", "run_nohead", "repo_m", "tok-done", "completed", "1 hour"),
        ("lease_other", "run_badbase", "repo_other", "tok-other", "active", "1 hour"),
        ("lease_absent", "run_nullbase", "repo_gone", "tok-absent", "active", "1 hour"),
    ] {
        let git = json!({
            "url": format!("/api/git/{repo}.git"), "repoId": repo, "branch": "ws/feature", "headSha": "",
            "baseRef": "refs/heads/main", "pushRef": format!("refs/autopilot/push/{run}"), "token": token,
        });
        sqlx::query(&format!(
            "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, git) values ($1, $2, 'rt_git', 1, now() + interval '{expires}', $3, $4)"
        ))
        .bind(id)
        .bind(run)
        .bind(status)
        .bind(git)
        .execute(db)
        .await
        .unwrap();
    }
    // The TypeScript hub may expire `lease_exp` at any moment; that is not the git endpoint's doing.
    let lease_rows = "select id, status, epoch, expires_at, git from leases where id <> 'lease_exp' order by id";
    let leases_before = rows_json(db, lease_rows).await;

    let refs = |mirror: &Path| json!(git(mirror, &["for-each-ref", "--format=%(refname) %(objectname)"]).lines().collect::<Vec<_>>());
    let work = root.join(if side == Side::Rust { "rust" } else { "typescript" });
    std::fs::create_dir_all(&work).unwrap();
    let client = Client { server, side, work: work.clone() };
    let repo = "<server>/api/git/repo_m.git";
    let outcome = |steps: &mut Steps, name: &str, value: Value| {
        let value = json!({ "git": value, "mirror": refs(&repos.mirror) });
        steps.observe(name, (200, value), "", "");
    };

    outcome(&mut steps, "clone with the lease token", client.run(Some("tok-valid"), &["clone", "-q", repo, "clone"]));
    let clone = work.join("clone");
    outcome(&mut steps, "refs the lease sees", json!(git(&clone, &["for-each-ref", "--format=%(refname)"]).lines().collect::<Vec<_>>()));
    let (in_clone, origin) = (Client { server, side, work: clone.clone() }, "origin");
    git(&clone, &["remote", "set-url", origin, &repo.replace("<server>", &server.base.replacen("http://", "http://worker:tok-valid@", 1))]);
    outcome(&mut steps, "fetch a hidden branch", in_clone.run(None, &["fetch", "-q", origin, "secret/other"]));
    outcome(&mut steps, "fetch a hidden commit by id", in_clone.run(None, &["fetch", "-q", origin, &git(&repos.mirror, &["rev-parse", "release"])]));
    git(&clone, &["checkout", "-q", "-b", "work", "origin/ws/feature"]);
    commit(&clone, "w.txt", "work\n", "the worker's commit");
    outcome(&mut steps, "push the lease's ref", in_clone.run(None, &["push", "-q", origin, "HEAD:refs/autopilot/push/run_ok"]));
    outcome(&mut steps, "push the branch itself", in_clone.run(None, &["push", "-q", origin, "HEAD:refs/heads/ws/feature"]));
    outcome(&mut steps, "push another branch", in_clone.run(None, &["push", "-q", origin, "HEAD:refs/heads/evil"]));
    outcome(&mut steps, "delete the lease's ref", in_clone.run(None, &["push", "-q", origin, ":refs/autopilot/push/run_ok"]));
    for (name, token) in [
        ("clone with an unknown token", "tok-unknown"),
        ("clone with an expired lease's token", "tok-expired"),
        ("clone with a completed lease's token", "tok-done"),
        ("clone with another repository's lease token", "tok-other"),
    ] {
        outcome(&mut steps, name, client.run(Some(token), &["clone", "-q", repo, &format!("refused-{token}")]));
    }
    outcome(&mut steps, "clone a repository with no mirror", client.run(Some("tok-absent"), &["clone", "-q", "<server>/api/git/repo_gone.git", "gone"]));
    git(&repos.mirror, &["update-ref", "-d", "refs/autopilot/push/run_ok"]);

    for (path, token, owner) in [
        ("/api/git/repo_m.git/info/refs?service=git-upload-pack", Some("tok-valid"), RUST),
        ("/api/git/repo_m.git/info/refs?service=git-upload-pack", Some("tok-unknown"), TS),
        ("/api/git/repo_m.git/info/refs?service=git-upload-pack", None, TS),
        ("/api/git/repo_m.git/HEAD", Some("tok-valid"), RUST),
        ("/api/git/repo_m.git/info/refs", Some("tok-valid"), RUST),
        ("/api/git/.hidden.git/info/refs?service=git-upload-pack", Some("tok-valid"), RUST),
        ("/api/git/repo_gone.git/info/refs?service=git-upload-pack", Some("tok-absent"), RUST),
    ] {
        let (status, value, served) = get(server, side, path, token).await;
        let shown = match value {
            Value::String(text) if text.starts_with("001e# service=") => json!(text.lines().next()),
            other => other,
        };
        steps.observe(&format!("GET {path} with {token:?}"), (status, shown), &served, owner);
    }
    let leases_after = rows_json(db, lease_rows).await;
    let mut failures = steps.finish();
    if leases_before != leases_after {
        failures.push(format!("the git endpoint changed the leases:\n  before {leases_before}\n  after  {leases_after}"));
    }
    failures
}

#[tokio::test(flavor = "multi_thread")]
async fn git_routes_answer_as_recorded() {
    let mut failures = Vec::new();
    for hub in ["typescript", "rust"] {
        let Some(database) = Database::open().await else { return };
        let data_dir = database.data_dir();
        let root = data_dir.parent().unwrap().join("git");
        std::fs::create_dir_all(&root).unwrap();
        let server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", hub)]).await;
        let db = database.pool().await;
        let repos = build_repos(&root, &data_dir);
        seed(&db, &data_dir, &root, &repos).await;

        let masks = vec![
            (data_dir.to_string_lossy().into_owned(), "<data>".to_string()),
            (root.to_string_lossy().into_owned(), "<root>".to_string()),
            (server.base.clone(), "<server>".to_string()),
        ];
        let found = diffs(&server, &repos.source, masks.clone()).await;
        failures.extend(found.into_iter().map(|failure| format!("[{hub} hub] {failure}")));
        if hub == "typescript" {
            failures.extend(transport(&server, &db, &repos, &root, masks).await);
        }

        drop(server);
        db.close().await;
        database.close().await;
    }
    assert!(failures.is_empty(), "{} difference(s):\n{}", failures.len(), failures.join("\n"));
}

/// Whether a mirror still has the config `ensureMirrorConfig` replaces.
fn config_stale(mirror: &Path) -> bool {
    git_command(mirror, &["config", "--get", "gc.auto"]).output().unwrap().stdout.is_empty()
}

/// A lock held elsewhere holds back the mirror writes of both processes; once it is released, both make them.
#[tokio::test(flavor = "multi_thread")]
async fn mirror_writes_wait_for_the_advisory_lock() {
    let Some(database) = Database::open().await else { return };
    let data_dir = database.data_dir();
    let root = data_dir.parent().unwrap().join("git");
    std::fs::create_dir_all(&root).unwrap();
    let server = start_with(&data_dir, &database.url, &[("AUTOPILOT_WORKER_HUB", "rust")]).await;
    let db = database.pool().await;
    let repos = build_repos(&root, &data_dir);
    seed(&db, &data_dir, &root, &repos).await;
    let mirror = data_dir.join("repos/repo_c.git");
    assert!(config_stale(&mirror));

    let (release, released) = tokio::sync::oneshot::channel::<()>();
    let (held, holding) = tokio::sync::oneshot::channel::<()>();
    let holder = {
        let (db, mirror) = (db.clone(), mirror.clone());
        tokio::spawn(async move {
            with_mirror_lock(&db, &mirror, async {
                held.send(()).unwrap();
                released.await.unwrap();
            })
            .await
            .unwrap();
        })
    };
    holding.await.unwrap();
    let read = |side: Side| {
        let (http, url) = (server.http.clone(), format!("{}/api/workstreams/ws_stale_config/diff", server.base));
        tokio::spawn(async move {
            let mut request = http.get(url).bearer_auth(TOKEN);
            if side == Side::TypeScript {
                request = request.header("x-autopilot-legacy", "1");
            }
            let response = request.send().await.unwrap();
            let served = response.headers().get("x-autopilot-served-by").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
            (served, response.json::<Value>().await.unwrap())
        })
    };
    let (rust, typescript) = (read(Side::Rust), read(Side::TypeScript));
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let waited = !rust.is_finished() && !typescript.is_finished() && config_stale(&mirror);
    release.send(()).unwrap();
    holder.await.unwrap();
    let (rust, typescript) = (rust.await.unwrap(), typescript.await.unwrap());
    let written = !config_stale(&mirror);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(waited, "a mirror write went ahead while another process held the mirror's lock");
    assert!(written, "the writes did not happen once the lock was released");
    assert_eq!((rust.0.as_str(), typescript.0.as_str()), ("rust", "typescript"));
    assert_eq!(rust.1, typescript.1);
    assert_eq!(rust.1["state"], json!("changed"));
}
