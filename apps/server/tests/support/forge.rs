use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use super::delegation::{finish, stage_with, Stage};
use super::git::{commit, git};
use super::http_stub::{serve, Stub};
use super::worker::execute;

const FORGE_REMOTE: &str = "https://gitlab.example.test/acme/app.git";
/// The change of `ptask_b`, "Fix the login", touches authentication.
pub const HIGH_RISK_CHANGE: i64 = 13;

fn gitlab(method: &str, target: &str, body: &str) -> (u16, String) {
    let path = target.split('?').next().unwrap_or(target);
    let merge_request = |iid: i64| json!({ "iid": iid, "web_url": format!("https://gitlab.example.test/acme/app/-/merge_requests/{iid}"), "state": "opened", "source_branch": "autopilot/work" }).to_string();
    let diff = |path: &str| json!([{ "old_path": path, "new_path": path, "diff": "@@ -0,0 +1 @@\n+It adds up\n" }]).to_string();
    match (method, path) {
        ("GET", "/api/v4/user") => (200, json!({ "id": 7, "username": "stub-user" }).to_string()),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests") if body.contains("Fix the menu") => (422, json!({ "message": "The menu is locked" }).to_string()),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests") => (201, merge_request(if body.contains("Fix the login") { HIGH_RISK_CHANGE } else { 12 })),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/12/diffs") => (200, diff("notes.md")),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/13/diffs") => (200, diff("src/auth/login.ts")),
        ("POST", "/api/v4/projects/acme%2Fapp/merge_requests/12/notes" | "/api/v4/projects/acme%2Fapp/merge_requests/13/notes") => (201, json!({ "id": 1 }).to_string()),
        _ => (404, json!({ "message": "404 Not found" }).to_string()),
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    #[default]
    GitLab,
    GitHub,
}

struct Change {
    number: i64,
    source: PathBuf,
    branch: String,
    state: &'static str,
}

impl Change {
    fn head(&self) -> String {
        git(&self.source, &["rev-parse", &format!("refs/heads/{}", self.branch)])
    }
}

/// One change, which merging moves on along with the `main` of its repository, and the reviews people gave it.
#[derive(Default)]
pub struct Forge {
    kind: Kind,
    /// The account opened the change itself, so the forge takes no review from it.
    own: bool,
    change: Mutex<Option<Change>>,
    reviews: Mutex<Vec<Value>>,
}

impl Forge {
    pub fn on(kind: Kind) -> Arc<Forge> {
        Arc::new(Forge { kind, ..Forge::default() })
    }

    pub fn of_its_author(kind: Kind) -> Arc<Forge> {
        Arc::new(Forge { kind, own: true, ..Forge::default() })
    }

    /// Puts the change of `branch` in this state, as someone does on the forge itself.
    pub fn set(&self, stage: &Stage, branch: &str, state: &'static str) {
        self.set_change(stage, 12, branch, state);
    }

    pub fn set_change(&self, stage: &Stage, number: i64, branch: &str, state: &'static str) {
        *self.change.lock().unwrap() = Some(Change { number, source: stage.database.data_dir().join("source"), branch: branch.into(), state });
    }

    /// The reviews and comments the forge has, without what Autopilot itself said.
    pub fn reviews(&self) -> Vec<Value> {
        self.reviews.lock().unwrap().clone()
    }

    fn answer(&self, method: &str, target: &str, body: &str) -> Option<(u16, String)> {
        let mut change = self.change.lock().unwrap();
        let change = change.as_mut()?;
        let path = target.split('?').next()?;
        let action = path.strip_prefix(match self.kind {
            Kind::GitLab => "/api/v4/projects/acme%2Fapp/merge_requests/",
            Kind::GitHub => "/repos/acme/app/pulls/",
        })?;
        let action = action.strip_prefix(&change.number.to_string())?;
        if (method, action) == ("PUT", "/merge") {
            git(&change.source, &["update-ref", "refs/heads/main", &format!("refs/heads/{}", change.branch)]);
            change.state = "merged";
        }
        let body: Value = serde_json::from_str(body).unwrap_or_default();
        let head = change.head();
        match self.kind {
            Kind::GitLab => self.gitlab(change, &head, method, action, &body),
            Kind::GitHub => self.github(change, &head, method, action, &body),
        }
        .map(|(status, answer)| (status, answer.to_string()))
    }

    fn gitlab(&self, change: &Change, head: &str, method: &str, action: &str, body: &Value) -> Option<(u16, Value)> {
        let mut reviews = self.reviews.lock().unwrap();
        let approved = |entry: &Value| entry["approved"] == true;
        Some(match (method, action) {
            ("GET", "") | ("PUT", "/merge") => {
                let merged = (change.state == "merged").then_some(head);
                let number = change.number;
                (200, json!({ "iid": number, "web_url": format!("https://gitlab.example.test/acme/app/-/merge_requests/{number}"), "state": change.state, "merge_status": "can_be_merged",
                              "source_branch": change.branch, "sha": head, "merge_commit_sha": merged }))
            }
            ("GET", "/approvals") => (200, json!({ "user_has_approved": reviews.iter().any(approved) })),
            ("POST", "/approve") if self.own => (401, json!({ "message": "401 Unauthorized" })),
            ("POST", "/approve") if body["sha"] != head => (409, json!({ "message": "SHA does not match HEAD of source branch" })),
            ("POST", "/approve") => {
                reviews.push(json!({ "approved": true, "sha": head }));
                (201, json!({}))
            }
            ("POST", "/unapprove") => {
                reviews.retain(|entry| !approved(entry));
                (201, json!({}))
            }
            ("GET", "/notes") => (200, reviews.iter().rev().filter(|entry| !approved(entry)).cloned().collect()),
            ("POST", "/notes") if body["body"].as_str().is_some_and(|note| note.contains("autopilot-review")) => {
                reviews.push(json!({ "body": body["body"] }));
                (201, json!({ "id": 1 }))
            }
            _ => return None,
        })
    }

    fn github(&self, change: &Change, head: &str, method: &str, action: &str, body: &Value) -> Option<(u16, Value)> {
        let mut reviews = self.reviews.lock().unwrap();
        let merged = change.state == "merged";
        Some(match (method, action) {
            ("GET", "") => (
                200,
                json!({ "number": change.number, "html_url": format!("https://github.com/acme/app/pull/{}", change.number), "state": if change.state == "opened" { "open" } else { "closed" }, "merged": merged,
                        "mergeable": true, "mergeable_state": "clean", "head": { "ref": change.branch, "sha": head }, "base": { "sha": "base" }, "merge_commit_sha": head }),
            ),
            ("PUT", "/merge") => (200, json!({ "merged": true, "sha": head })),
            ("GET", "/reviews") => (200, json!(*reviews)),
            ("POST", "/reviews") => match body["event"].as_str()? {
                "APPROVE" if self.own => (422, json!({ "message": "Unprocessable Entity", "errors": ["Can not approve your own pull request"] })),
                "REQUEST_CHANGES" if self.own => (422, json!({ "message": "Unprocessable Entity", "errors": ["Can not request changes on your own pull request"] })),
                event => {
                    let state = match event {
                        "APPROVE" => "APPROVED",
                        "REQUEST_CHANGES" => "CHANGES_REQUESTED",
                        _ => "COMMENTED",
                    };
                    reviews.push(json!({ "state": state, "body": body["body"], "commit_id": body["commit_id"] }));
                    (200, json!({ "id": reviews.len() }))
                }
            },
            _ => return None,
        })
    }
}

/// GitHub as far as a change needs it before a person has looked at it.
fn github(method: &str, target: &str) -> (u16, String) {
    let path = target.split('?').next().unwrap_or(target);
    let answer = match (method, path) {
        ("GET", "/user") => json!({ "id": 7, "login": "stub-user" }),
        ("GET", "/repos/acme/app") => json!({ "allow_merge_commit": true }),
        ("GET", "/repos/acme/app/pulls") => json!([]),
        ("POST", "/repos/acme/app/pulls") => json!({ "number": 12, "html_url": "https://github.com/acme/app/pull/12", "state": "open" }),
        ("GET", "/repos/acme/app/pulls/12/files") => json!([{ "filename": "notes.md", "status": "added", "changes": 1, "additions": 1, "deletions": 0, "patch": "@@ -0,0 +1 @@\n+It adds up" }]),
        ("POST", "/repos/acme/app/issues/12/comments") => json!({ "id": 1 }),
        _ => return (404, json!({ "message": "Not Found" }).to_string()),
    };
    (200, answer.to_string())
}

/// A delegating project on a stub of GitLab whose workflow sends Engineering's changes to Review and its comments back.
pub async fn reviewed() -> Option<(Stage, Stub)> {
    reviewed_on(Arc::default()).await
}

pub async fn reviewed_on(forge: Arc<Forge>) -> Option<(Stage, Stub)> {
    let kind = forge.kind;
    let stub = serve(move |method, target, body| {
        forge.answer(method, target, body).unwrap_or_else(|| if kind == Kind::GitHub { github(method, target) } else { gitlab(method, target, body) })
    })
    .await;
    let url = stub.url();
    let remote = if kind == Kind::GitHub { "https://github.com/acme/app.git" } else { FORGE_REMOTE };
    let github_token = if kind == Kind::GitHub { "stub-token" } else { "" };
    let stage = stage_with(|data_dir: &Path| {
        let instead_of = format!("url.{}.insteadOf", data_dir.join("source").display());
        [
            ("GITLAB_HOST", url.as_str()),
            ("GITLAB_TOKEN", "stub-token"),
            ("GL_TOKEN", ""),
            ("AUTOPILOT_GITHUB_API_URL", url.as_str()),
            ("GITHUB_TOKEN", github_token),
            ("GH_TOKEN", ""),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", instead_of.as_str()),
            ("GIT_CONFIG_VALUE_0", remote),
            ("AUTOPILOT_CHANGE_SYNC_MS", "0"),
            ("CI_RESPONDER_POLL_MS", "0"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .to_vec()
    })
    .await?;
    execute(&stage.db, &format!("update repos set remote_url = '{remote}' where id = 'repo_del'")).await;
    let workflow = json!(autopilot_contracts::project_workflow::new_project_workflow());
    sqlx::query("update projects set configuration = configuration || jsonb_build_object('workflow', $1::jsonb)").bind(workflow).execute(&stage.db).await.unwrap();
    Some((stage, stub))
}

/// Commits something new on the run's branch and completes it.
pub async fn engineer(stage: &mut Stage, lease: &Value) {
    let home = std::path::PathBuf::from(lease["workspace"]["path"].as_str().unwrap());
    commit(&home, "notes.md", &format!("Made by {}\n", lease["runId"].as_str().unwrap()), "Make it add up");
    finish(&mut stage.worker, lease, "completed", None).await;
}

/// Where this branch is on the forge.
pub fn pushed_head(stage: &Stage, branch: &str) -> String {
    git(&stage.database.data_dir().join("source"), &["rev-parse", &format!("refs/heads/{branch}")])
}
