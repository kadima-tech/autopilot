use std::sync::Mutex;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use super::account::{missing_scopes, oauth_base_url, parse_config, parse_oauth_settings, requested_scopes, Env};
use super::api::{api_request, reauthorization_message, redact_secrets, Credential, Http, Reply, Request};
use super::app_releases::{asset_request, newest_dev_build, parse_dev_build, repository_from_env, DEV_BUILD_MARKER};
use super::bug_report::{build_body, file, options_from_env, symptom, BugReportDeps, BugReportError};
use super::bug_report_store::{BugReportStore, STORE_PATH};
use super::ci::{check_status, github_check, github_run};
use super::deployments::deployment_state;
use super::forge::{github_git_env, is_github_remote, merge_methods_for, probe, refuses_merge_method, GitHub, Identity, IdentityCache, IdentitySource, GITHUB_PACKAGES_AUTH_VAR};
use super::repos::{self, NewRepository};
use autopilot_contracts::bug_report::BUG_REPORT_MARKER;
use autopilot_contracts::js;

#[derive(Debug, Clone)]
struct Sent {
    method: String,
    url: String,
    body: Value,
    headers: Vec<(&'static str, String)>,
}

impl Sent {
    fn path(&self) -> String {
        let after_host = self.url.splitn(4, '/').nth(3).unwrap_or_default();
        format!("/{}", after_host.split('?').next().unwrap_or_default())
    }

    fn target(&self) -> String {
        let after_host = self.url.splitn(4, '/').nth(3).unwrap_or_default();
        format!("/{after_host}")
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| *key == name).map(|(_, value)| value.as_str())
    }
}

type Answer = Box<dyn Fn(&Sent) -> (u16, Value) + Send + Sync>;

struct FakeGitHub {
    answer: Answer,
    sent: Mutex<Vec<Sent>>,
}

impl FakeGitHub {
    fn new(answer: impl Fn(&Sent) -> (u16, Value) + Send + Sync + 'static) -> FakeGitHub {
        FakeGitHub { answer: Box::new(answer), sent: Mutex::new(Vec::new()) }
    }

    fn always(status: u16, body: Value) -> FakeGitHub {
        FakeGitHub::new(move |_| (status, body.clone()))
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    fn urls(&self) -> Vec<String> {
        self.sent().into_iter().map(|sent| sent.url).collect()
    }
}

impl Http for FakeGitHub {
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>> {
        let sent = Sent { method: request.method.to_string(), url: request.url.clone(), body: request.body_json(), headers: request.headers.clone() };
        self.sent.lock().unwrap().push(sent.clone());
        let (status, body) = (self.answer)(&sent);
        let body = match body {
            Value::String(text) => text,
            other => other.to_string(),
        };
        Box::pin(async move { Ok(Reply::new(status, body)) })
    }
}

struct Fixed(Option<Identity>);

impl IdentitySource for Fixed {
    fn identity(&self) -> BoxFuture<'_, Option<Identity>> {
        let identity = self.0.clone();
        Box::pin(async move { identity })
    }
}

const API: &str = "https://api.github.com";
const REMOTE: &str = "git@github.com:acme/app.git";

fn octo() -> Fixed {
    Fixed(Some(Identity { token: "ghp_test".into(), login: "octo".into() }))
}

fn forge<'a>(http: &'a FakeGitHub, identity: &'a Fixed) -> GitHub<'a> {
    GitHub { api: API.into(), http, identity, db: None, now_ms: 0.0 }
}

async fn call(http: &FakeGitHub, method: &str, args: Value) -> Result<Value, crate::plugin_host::process::CallError> {
    let identity = octo();
    let args = args.as_array().cloned().unwrap_or_default();
    let result = forge(http, &identity).call(method, &args).await;
    for sent in http.sent() {
        assert_eq!(sent.header("authorization"), Some("Bearer ghp_test"));
    }
    result
}

const PATCH: &str = "diff --git a/src/a.ts b/src/a.ts\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1 +1,2 @@\n-a\n+b\n+c\ndiff --git a/docs/new.md b/docs/new.md\n--- /dev/null\n+++ b/docs/new.md\n@@ -0,0 +1 @@\n+hello";

#[tokio::test]
async fn github_compares_a_branch_with_its_base_without_a_clone() {
    let github = FakeGitHub::always(
        200,
        json!({
            "ahead_by": 2,
            "behind_by": 1,
            "html_url": "https://github.com/acme/app/compare/main...ws/checkout",
            "commits": [{ "sha": "aaa", "commit": { "message": "First\n\nbody" } }, { "sha": "bbb", "commit": { "message": "Second" } }],
            "files": [
                { "filename": "src/a.ts", "status": "modified", "additions": 2, "deletions": 1, "changes": 3, "patch": "@@ -1 +1,2 @@\n-a\n+b\n+c" },
                { "filename": "docs/new.md", "status": "added", "additions": 1, "deletions": 0, "changes": 1, "patch": "@@ -0,0 +1 @@\n+hello" },
                { "filename": "src/moved.ts", "previous_filename": "src/old.ts", "status": "renamed", "additions": 0, "deletions": 0, "changes": 0 },
                { "filename": "logo.png", "status": "added", "additions": 0, "deletions": 0, "changes": 0 },
            ],
        }),
    );
    let comparison = call(&github, "compare", json!([REMOTE, "main", "ws/checkout"])).await.unwrap();
    assert_eq!(github.urls(), ["https://api.github.com/repos/acme/app/compare/main...ws/checkout?per_page=100"]);
    assert_eq!(
        comparison,
        json!({
            "aheadBy": 2,
            "behindBy": 1,
            "commits": [{ "sha": "bbb", "subject": "Second" }, { "sha": "aaa", "subject": "First" }],
            "truncated": false,
            "url": "https://github.com/acme/app/compare/main...ws/checkout",
            "files": [
                { "path": "src/a.ts", "additions": 2, "deletions": 1, "status": "modified" },
                { "path": "docs/new.md", "additions": 1, "deletions": 0, "status": "added" },
                { "path": "src/moved.ts", "additions": 0, "deletions": 0, "status": "renamed" },
                { "path": "logo.png", "additions": 0, "deletions": 0, "status": "added" },
            ],
            "patch": PATCH,
        })
    );
}

#[tokio::test]
async fn a_branchs_files_are_listed_without_its_folders() {
    let github = FakeGitHub::always(200, json!({ "tree": [{ "type": "tree", "path": "ios" }, { "type": "blob", "path": "ios/Podfile" }, { "type": "commit", "path": "vendored" }], "truncated": false }));
    assert_eq!(call(&github, "files", json!([REMOTE, "main"])).await.unwrap(), json!(["ios/Podfile"]));
    assert_eq!(github.urls(), ["https://api.github.com/repos/acme/app/git/trees/main?recursive=1"]);
    let empty = FakeGitHub::always(409, json!({ "message": "Git Repository is empty." }));
    assert!(call(&empty, "files", json!([REMOTE, "main"])).await.unwrap_err().message.contains("Git Repository is empty."));
}

#[tokio::test]
async fn a_comparison_is_partial_at_the_file_limit_or_when_a_patch_was_left_out() {
    let files: Vec<Value> = (0..300).map(|index| json!({ "filename": format!("f{index}.ts"), "status": "modified", "additions": 1, "deletions": 0, "changes": 1, "patch": "@@ -1 +1 @@\n+x" })).collect();
    let github = FakeGitHub::always(200, json!({ "ahead_by": 1, "files": files }));
    let capped = call(&github, "compare", json!([REMOTE, "main", "ws/big"])).await.unwrap();
    assert_eq!(capped["truncated"], true);
    assert_eq!(capped["files"].as_array().unwrap().len(), 300);
    assert_eq!(capped["url"], "https://github.com/acme/app/compare/main...ws/big");
    assert_eq!(github.sent().len(), 1);

    let huge = FakeGitHub::always(200, json!({ "ahead_by": 1, "files": [{ "filename": "huge.json", "status": "modified", "additions": 9000, "deletions": 0, "changes": 9000 }] }));
    let comparison = call(&huge, "compare", json!([REMOTE, "main", "ws/huge"])).await.unwrap();
    assert_eq!(comparison["truncated"], true);
    assert_eq!(comparison["patch"], "");
    assert_eq!(comparison["files"], json!([{ "path": "huge.json", "additions": 9000, "deletions": 0, "status": "modified" }]));
}

#[tokio::test]
async fn a_merged_pull_request_still_lists_its_own_files() {
    let github = FakeGitHub::always(
        200,
        json!([
            { "filename": "src/a.ts", "status": "modified", "additions": 2, "deletions": 1, "changes": 3, "patch": "@@ -1 +1,2 @@\n-a\n+b\n+c" },
            { "filename": "logo.png", "status": "added", "additions": 0, "deletions": 0, "changes": 0 },
        ]),
    );
    let comparison = call(&github, "changeRequestDiff", json!([REMOTE, 7])).await.unwrap();
    assert_eq!(github.urls(), ["https://api.github.com/repos/acme/app/pulls/7/files?per_page=100&page=1"]);
    assert_eq!(comparison["aheadBy"], 0);
    assert_eq!(comparison["files"], json!([{ "path": "src/a.ts", "additions": 2, "deletions": 1, "status": "modified" }, { "path": "logo.png", "additions": 0, "deletions": 0, "status": "added" }]));
    assert!(comparison["patch"].as_str().unwrap().contains("+b"));
    assert_eq!(comparison["truncated"], false);
    assert_eq!(comparison["url"], "https://github.com/acme/app/pull/7");
}

#[tokio::test]
async fn a_branch_github_does_not_have_names_both_refs() {
    let github = FakeGitHub::always(404, json!({ "message": "Not Found" }));
    let err = call(&github, "compare", json!([REMOTE, "main", "ws/missing"])).await.unwrap_err();
    assert_eq!(err.message, "GitHub could not compare main with ws/missing: Not Found");
    assert_eq!(err.name.as_deref(), Some("ForgeRefNotFoundError"));
}

#[tokio::test]
async fn github_closes_a_superseded_pull_request_with_a_comment_saying_why() {
    let github = FakeGitHub::always(200, json!({ "number": 7, "html_url": "https://github.com/acme/app/pull/7", "state": "closed", "merged": false }));
    let closed = call(&github, "closeChangeRequest", json!([{ "repo": { "slug": "acme/app", "remoteUrl": REMOTE }, "number": 7, "comment": "Superseded." }])).await.unwrap();
    let sent: Vec<(String, String, Value)> = github.sent().into_iter().map(|sent| (sent.method, sent.url, sent.body)).collect();
    assert_eq!(
        sent,
        [
            ("POST".to_string(), "https://api.github.com/repos/acme/app/issues/7/comments".to_string(), json!({ "body": "Superseded." })),
            ("PATCH".to_string(), "https://api.github.com/repos/acme/app/pulls/7".to_string(), json!({ "state": "closed" })),
            ("GET".to_string(), "https://api.github.com/repos/acme/app/pulls/7".to_string(), Value::Null),
        ]
    );
    assert_eq!(closed["state"], "closed");
    assert_eq!(closed["merged"], false);
}

#[tokio::test]
async fn github_comments_on_a_pull_request_without_closing_it() {
    let github = FakeGitHub::always(200, json!({ "id": 1 }));
    call(&github, "commentOnChangeRequest", json!([{ "repo": { "slug": "acme/app", "remoteUrl": REMOTE }, "number": 7, "body": "Please remove the FIXME." }])).await.unwrap();
    let sent: Vec<(String, String, Value)> = github.sent().into_iter().map(|sent| (sent.method, sent.url, sent.body)).collect();
    assert_eq!(sent, [("POST".to_string(), "https://api.github.com/repos/acme/app/issues/7/comments".to_string(), json!({ "body": "Please remove the FIXME." }))]);
}

#[tokio::test]
async fn github_names_its_reason_when_it_refuses_to_close_a_pull_request() {
    let github = FakeGitHub::always(403, json!({ "message": "Resource not accessible by integration" }));
    let err = call(&github, "closeChangeRequest", json!([{ "repo": { "slug": "acme/app", "remoteUrl": REMOTE }, "number": 7 }])).await.unwrap_err();
    assert_eq!(err.message, "GitHub refused to close pull request #7: Resource not accessible by integration");
}

fn review_of(decision: Value) -> Value {
    let mut review = json!({ "repo": { "slug": "acme/app", "remoteUrl": REMOTE }, "number": 7, "sha": "abc", "comments": "Round the totals.", "key": "k1" });
    review.as_object_mut().unwrap().extend(decision.as_object().unwrap().clone());
    json!([review])
}

const REVIEWS: &str = "https://api.github.com/repos/acme/app/pulls/7/reviews";

#[tokio::test]
async fn github_gets_a_persons_review_at_the_commit_they_read() {
    for (approves, event) in [(true, "APPROVE"), (false, "REQUEST_CHANGES")] {
        let github = FakeGitHub::new(|sent| if sent.method == "GET" { (200, json!([{ "body": "Older", "state": "COMMENTED" }])) } else { (200, json!({ "id": 1 })) });
        let answer = call(&github, "reviewChangeRequest", review_of(json!({ "approves": approves }))).await.unwrap();
        assert_eq!(answer, json!({ "postedAs": "review", "existed": false }));
        let sent = github.sent();
        assert_eq!((sent[0].url.as_str(), sent[1].url.as_str(), sent.len()), (format!("{REVIEWS}?per_page=100&page=1").as_str(), REVIEWS, 2));
        assert_eq!(sent[1].body, json!({ "event": event, "body": "Round the totals.\n\n<!-- autopilot-review:k1 -->", "commit_id": "abc" }));
    }
}

#[tokio::test]
async fn github_does_not_get_the_same_review_twice() {
    let github = FakeGitHub::new(|sent| {
        let full: Vec<Value> = (0..100).map(|id| json!({ "id": id, "body": "Older", "state": "COMMENTED" })).collect();
        if sent.url.ends_with("&page=1") { (200, json!(full)) } else { (200, json!([{ "body": "Fine.\n\n<!-- autopilot-review:k1 -->", "state": "APPROVED" }])) }
    });
    let answer = call(&github, "reviewChangeRequest", review_of(json!({ "approves": true }))).await.unwrap();
    assert_eq!(answer, json!({ "postedAs": "review", "existed": true }));
    assert!(github.sent().iter().all(|sent| sent.method == "GET"), "{:?}", github.urls());
}

#[tokio::test]
async fn github_gets_a_comment_from_the_account_that_opened_the_pull_request() {
    for (approves, said) in [(true, "Approved in Autopilot."), (false, "Changes requested in Autopilot.")] {
        let github = FakeGitHub::new(|sent| match (sent.method.as_str(), sent.body["event"].as_str()) {
            ("GET", _) => (200, json!([])),
            (_, Some("COMMENT")) => (200, json!({ "id": 1 })),
            _ => (422, json!({ "message": "Unprocessable Entity", "errors": ["Can not approve your own pull request"] })),
        });
        let answer = call(&github, "reviewChangeRequest", review_of(json!({ "approves": approves }))).await.unwrap();
        assert_eq!(answer, json!({ "postedAs": "comment", "existed": false }));
        let comment = github.sent().pop().unwrap().body;
        assert_eq!((&comment["event"], &comment["commit_id"]), (&json!("COMMENT"), &json!("abc")));
        assert!(comment["body"].as_str().unwrap().starts_with(said), "{comment}");
    }
    let github = FakeGitHub::new(|sent| if sent.method == "GET" { (200, json!([])) } else { (422, json!({ "message": "No commit found for SHA: abc" })) });
    let err = call(&github, "reviewChangeRequest", review_of(json!({ "approves": true }))).await.unwrap_err();
    assert_eq!(err.message, "GitHub refused the review of pull request #7: No commit found for SHA: abc");
    assert_eq!(github.sent().len(), 2, "another refusal is not worked around");
}

fn pull() -> Value {
    json!([{ "repo": { "slug": "acme/app", "remoteUrl": REMOTE }, "number": 7, "sha": "abc" }])
}

fn merges(github: &FakeGitHub) -> Vec<String> {
    github.sent().into_iter().filter(|sent| sent.method == "PUT").map(|sent| sent.body["merge_method"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn github_merges_with_the_method_the_repository_allows() {
    let github = FakeGitHub::new(|sent| {
        if sent.method == "GET" {
            (200, json!({ "allow_merge_commit": false, "allow_squash_merge": true, "allow_rebase_merge": true }))
        } else {
            (200, json!({ "merged": true, "sha": "squashed", "message": "Pull Request successfully merged" }))
        }
    });
    let merged = call(&github, "mergeChangeRequest", pull()).await.unwrap();
    let sent: Vec<(String, String, Value)> = github.sent().into_iter().map(|sent| (sent.method, sent.url, sent.body)).collect();
    assert_eq!(
        sent,
        [
            ("GET".to_string(), "https://api.github.com/repos/acme/app".to_string(), Value::Null),
            ("PUT".to_string(), "https://api.github.com/repos/acme/app/pulls/7/merge".to_string(), json!({ "merge_method": "squash", "sha": "abc" })),
        ]
    );
    assert_eq!(merged, json!({ "merged": true, "sha": "squashed", "message": "Pull Request successfully merged" }));
}

#[tokio::test]
async fn github_tries_the_next_merge_method_when_it_refuses_one_the_settings_did_not_rule_out() {
    let github = FakeGitHub::new(|sent| {
        if sent.method == "GET" {
            return (403, json!({ "message": "Forbidden" }));
        }
        if sent.body["merge_method"] == "merge" {
            (405, json!({ "message": "Merge commits are not allowed on this repository." }))
        } else {
            (200, json!({ "merged": true, "sha": "squashed" }))
        }
    });
    let merged = call(&github, "mergeChangeRequest", pull()).await.unwrap();
    assert_eq!(merges(&github), ["merge", "squash"]);
    assert_eq!(merged["sha"], "squashed");
}

#[tokio::test]
async fn github_stops_at_a_refusal_that_is_not_about_the_merge_method() {
    let github = FakeGitHub::new(|sent| if sent.method == "GET" { (200, json!({})) } else { (405, json!({ "message": "Required status check \"test\" is expected." })) });
    let err = call(&github, "mergeChangeRequest", pull()).await.unwrap_err();
    assert_eq!(err.message, "GitHub refused to merge pull request #7: Required status check \"test\" is expected.");
    assert_eq!(merges(&github), ["merge"]);
}

#[test]
fn the_merge_methods_follow_the_repository_settings_unknown_ones_last() {
    assert_eq!(merge_methods_for(&json!({ "allow_merge_commit": true, "allow_squash_merge": true, "allow_rebase_merge": true })), ["merge", "squash", "rebase"]);
    assert_eq!(merge_methods_for(&json!({ "allow_merge_commit": false, "allow_squash_merge": false, "allow_rebase_merge": true })), ["rebase"]);
    assert_eq!(merge_methods_for(&json!({ "allow_squash_merge": true })), ["squash", "merge", "rebase"]);
    assert_eq!(merge_methods_for(&json!({})), ["merge", "squash", "rebase"]);
    assert_eq!(merge_methods_for(&json!({ "allow_merge_commit": false, "allow_squash_merge": false, "allow_rebase_merge": false })), ["merge"]);
    assert!(refuses_merge_method(405, "Merge commits are not allowed on this repository."));
    assert!(refuses_merge_method(405, "Squash merges are not allowed on this repository."));
    assert!(refuses_merge_method(405, "Repository rule violations found\n\nThis branch must not contain merge commits."));
    assert!(!refuses_merge_method(405, "Pull Request is not mergeable"));
    assert!(!refuses_merge_method(409, "Merge commits are not allowed on this repository."));
}

#[tokio::test]
async fn a_pull_request_reads_its_merge_state() {
    let github = FakeGitHub::always(200, json!({ "number": 7, "html_url": "u", "state": "open", "draft": false, "mergeable": false, "mergeable_state": "dirty", "head": { "ref": "ws/a", "sha": "h" }, "base": { "sha": "b" } }));
    let status = call(&github, "getChangeRequest", json!([{ "slug": "acme/app", "remoteUrl": null }, 7])).await.unwrap();
    assert_eq!((status["mergeableState"].as_str(), status["mergeable"].as_bool(), status["headBranch"].as_str(), status["baseSha"].as_str()), (Some("conflicting"), Some(false), Some("ws/a"), Some("b")));
    assert_eq!(status["mergeCommitSha"], Value::Null);
}

#[tokio::test]
async fn marking_a_draft_ready_goes_through_graphql() {
    let github = FakeGitHub::new(|sent| match sent.method.as_str() {
        "POST" if sent.body["query"].as_str().unwrap().starts_with("query") => (200, json!({ "data": { "repository": { "pullRequest": { "id": "PR_1", "isDraft": true } } } })),
        "POST" => (200, json!({ "data": {} })),
        _ => (200, json!({ "number": 7, "state": "open", "draft": false, "mergeable": true })),
    });
    let ready = call(&github, "markChangeRequestReady", json!([{ "repo": { "slug": "acme/app", "remoteUrl": null }, "number": 7 }])).await.unwrap();
    let sent = github.sent();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0].body["variables"], json!({ "owner": "acme", "name": "app", "number": 7 }));
    assert_eq!(sent[1].body["variables"], json!({ "id": "PR_1" }));
    assert_eq!(ready["mergeableState"], "mergeable");
}

#[tokio::test]
async fn without_a_credential_the_forge_says_so() {
    let github = FakeGitHub::always(200, json!({}));
    let nobody = Fixed(None);
    let api = forge(&github, &nobody);
    let err = api.call("createChangeRequest", &[json!({ "repo": { "slug": "acme/app" } })]).await.unwrap_err();
    assert_eq!(err.message, "GitHub is not authenticated");
    let detected = api.call("detect", &[]).await.unwrap();
    assert_eq!(detected["available"], false);
    assert!(detected["detail"].as_str().unwrap().contains("connect GitHub in Settings"));
    assert_eq!(api.call("gitEnv", &[json!(REMOTE)]).await.unwrap(), json!({}));
    assert_eq!(api.call("nope", &[]).await.unwrap_err().message, "It has no nope");
}

#[test]
fn github_remotes_are_recognised_in_https_and_ssh_form() {
    assert!(is_github_remote(Some("https://github.com/kadima-tech/autopilot.git")));
    assert!(is_github_remote(Some("git@github.com:kadima-tech/autopilot.git")));
    assert!(is_github_remote(Some("ssh://git@github.com/kadima-tech/autopilot.git")));
    assert!(!is_github_remote(Some("https://gitlab.com/a/b.git")));
    assert!(!is_github_remote(Some("/data/seed/notes-api")));
    assert!(!is_github_remote(None));
}

fn git_with(extra: &indexmap::IndexMap<String, String>, args: &[&str], input: Option<&str>) -> String {
    use std::io::Write;
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".gitconfig"), "[credential \"https://github.com\"]\n\thelper = \"!f() { echo username=someone-else; echo password=keychain-token; }; f\"\n").unwrap();
    let mut child = std::process::Command::new("git")
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .envs(extra.iter())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input.unwrap_or_default().as_bytes()).unwrap();
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

#[test]
fn git_authenticates_to_github_with_the_resolved_token_not_an_inherited_helper() {
    let out = git_with(&github_git_env("gho_resolved", []), &["credential", "fill"], Some("protocol=https\nhost=github.com\n\n"));
    assert!(out.lines().any(|line| line == "username=x-access-token"), "{out}");
    assert!(out.lines().any(|line| line == "password=gho_resolved"), "{out}");
    assert!(!out.contains("keychain-token"));
}

#[test]
fn github_ssh_remotes_are_rewritten_to_https() {
    let env = github_git_env("gho_resolved", []);
    for remote in ["git@github.com:kadima-tech/autopilot.git", "ssh://git@github.com/kadima-tech/autopilot.git"] {
        assert_eq!(git_with(&env, &["ls-remote", "--get-url", remote], None).trim(), "https://github.com/kadima-tech/autopilot.git");
    }
}

#[test]
fn existing_git_config_entries_are_kept_and_the_new_ones_appended() {
    let env = github_git_env("gho_resolved", [("GIT_CONFIG_COUNT", "1")]);
    assert_eq!(env.get("GIT_CONFIG_KEY_0"), None);
    assert_eq!(env.get("GIT_CONFIG_KEY_1").map(String::as_str), Some("credential.https://github.com.helper"));
    assert_eq!(env.get("GIT_CONFIG_COUNT").map(String::as_str), Some("5"));
    assert_eq!(env.get("AUTOPILOT_GITHUB_TOKEN").map(String::as_str), Some("gho_resolved"));
    assert_eq!(env.get("GH_TOKEN").map(String::as_str), Some("gho_resolved"), "gh uses the same token, not the machine's own login");
    assert_eq!(env.get(GITHUB_PACKAGES_AUTH_VAR).map(String::as_str), Some("gho_resolved"));
    let mut others: Vec<&String> = env.iter().filter(|(key, _)| !key.starts_with("GIT_CONFIG_")).map(|(_, value)| value).collect();
    others.dedup();
    assert_eq!(others, ["gho_resolved"], "no credential beyond the one token");
    assert!(env.iter().filter(|(key, _)| key.starts_with("GIT_CONFIG_")).all(|(_, value)| !value.contains("gho_resolved")), "the token is never part of the config values");
}

#[test]
fn npm_authenticates_to_github_packages_with_the_runs_token_and_to_no_other_registry() {
    let env = github_git_env("gho_resolved", []);
    let home = tempfile::tempdir().unwrap();
    let npmrc = home.path().join(".npmrc");
    std::fs::write(&npmrc, "").unwrap();
    // `npm config ls` prints every registry token it would send; the value itself is hidden.
    let Ok(output) = std::process::Command::new("npm")
        .args(["config", "ls"])
        .current_dir(home.path())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home.path())
        .env("npm_config_userconfig", &npmrc)
        .envs(env.iter())
        .output()
    else {
        eprintln!("skipped: npm is not installed");
        return;
    };
    let listed = String::from_utf8(output.stdout).unwrap();
    assert!(listed.lines().any(|line| line == "//npm.pkg.github.com/:_authToken = (protected)"), "{listed}");
    assert!(!listed.contains("registry.npmjs.org/:_authToken"));
    assert!(!listed.contains("gho_resolved"));
}

#[tokio::test]
async fn concurrent_callers_share_one_lookup_and_the_first_accepted_token_wins() {
    let github = FakeGitHub::new(|sent| if sent.header("authorization") == Some("Bearer gho_from_app") { (200, json!({ "login": "octocat" })) } else { (401, json!({})) });
    let cache = IdentityCache::new();
    let lookups = std::sync::atomic::AtomicUsize::new(0);
    let lookup = || async {
        let candidates: Vec<BoxFuture<'_, Option<String>>> = vec![
            Box::pin(async { None }),
            Box::pin(async {
                lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some("gho_from_app".to_string())
            }),
            Box::pin(async { panic!("the CLI is not asked once a token is found") }),
        ];
        cache.get(probe(&github, API, candidates)).await
    };
    let (first, second) = tokio::join!(lookup(), lookup());
    assert_eq!(first.as_ref().map(|identity| identity.token.as_str()), Some("gho_from_app"));
    assert_eq!(second.as_ref().map(|identity| identity.login.as_str()), Some("octocat"));
    assert_eq!(lookups.load(std::sync::atomic::Ordering::SeqCst), 1, "concurrent callers share one lookup, so a refresh token is used once");

    let rejected = IdentityCache::new();
    let none: Vec<BoxFuture<'_, Option<String>>> = vec![Box::pin(async { Some("gho_revoked".to_string()) })];
    assert_eq!(rejected.get(probe(&github, API, none)).await, None, "a token GitHub refuses is not used");

    let identity = Fixed(first);
    let api = forge(&github, &identity);
    assert_eq!(api.call("detect", &[]).await.unwrap()["account"], "octocat");
    assert_eq!(api.call("gitEnv", &[json!("git@github.com:kadima-tech/autopilot.git")]).await.unwrap()["AUTOPILOT_GITHUB_TOKEN"], "gho_from_app");
    assert_eq!(api.call("gitEnv", &[json!("https://gitlab.com/a/b.git")]).await.unwrap(), json!({}));
}

fn by_path(answer: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static) -> FakeGitHub {
    FakeGitHub::new(move |sent| answer(&sent.target()))
}

#[test]
fn check_runs_map_to_the_shared_statuses() {
    assert_eq!(check_status(Some("completed"), Some("success")), "passed");
    assert_eq!(check_status(Some("completed"), Some("failure")), "failed");
    assert_eq!(check_status(Some("completed"), Some("timed_out")), "failed");
    assert_eq!(check_status(Some("completed"), Some("skipped")), "skipped");
    assert_eq!(check_status(Some("completed"), Some("cancelled")), "cancelled");
    assert_eq!(check_status(Some("in_progress"), None), "running");
    assert_eq!(check_status(Some("queued"), None), "pending");
}

#[test]
fn a_finished_check_has_its_duration_and_a_running_one_counts_up_to_now() {
    let done = github_check(&json!({ "id": 7, "name": "test", "status": "completed", "conclusion": "success", "started_at": "2026-11-18T12:00:00Z", "completed_at": "2026-11-18T12:02:41Z" }), 0.0);
    assert_eq!(done["durationSeconds"], 161);
    assert_eq!(done["runId"], "7");
    let live = github_check(&json!({ "id": 8, "name": "build", "status": "in_progress", "started_at": "2026-11-18T12:00:00Z" }), js::parse_date_ms("2026-11-18T12:01:03Z").unwrap());
    assert_eq!(live["durationSeconds"], 63);
}

#[test]
fn only_a_finished_run_that_did_not_succeed_names_its_conclusion() {
    assert_eq!(github_run(&json!({ "status": "completed", "conclusion": "success" }), 0.0)["conclusion"], Value::Null);
    assert_eq!(github_run(&json!({ "status": "completed", "conclusion": "cancelled" }), 0.0)["conclusion"], "cancelled");
    assert_eq!(github_run(&json!({ "status": "queued" }), 0.0)["conclusion"], Value::Null);
}

#[tokio::test]
async fn github_reads_the_default_branch_heads_checks() {
    let github = by_path(|path| {
        if path == "/repos/acme/app/commits/main" {
            return (200, json!({ "sha": "aaa" }));
        }
        if path.starts_with("/repos/acme/app/commits/aaa/check-runs") {
            return (200, json!({ "check_runs": [{ "id": 1, "name": "test", "status": "completed", "conclusion": "failure", "started_at": "2026-11-18T12:00:00Z", "completed_at": "2026-11-18T12:00:30Z" }] }));
        }
        (500, json!({}))
    });
    let head = call(&github, "ci.head", json!(["acme/app", "main"])).await.unwrap();
    assert_eq!((head["branch"].as_str(), head["sha"].as_str(), head["status"].as_str(), head["checks"].as_array().unwrap().len()), (Some("main"), Some("aaa"), Some("failed"), 1));
}

#[tokio::test]
async fn a_branchs_runs_come_from_its_own_workflow_runs_a_pull_requests_marked_as_the_change() {
    let github = FakeGitHub::always(
        200,
        json!({ "workflow_runs": [
            { "id": 582, "name": "Checks", "run_number": 582, "head_sha": "9fa23c1", "status": "in_progress", "event": "push", "run_started_at": "2026-11-20T02:19:00Z" },
            { "id": 579, "name": "Checks", "run_number": 579, "head_sha": "b37d5f0", "status": "completed", "conclusion": "timed_out", "event": "pull_request", "run_started_at": "2026-11-19T10:00:00Z", "updated_at": "2026-11-19T10:10:00Z" },
        ] }),
    );
    let runs = call(&github, "ci.runs", json!(["acme/app", "agent/ci scope", 412])).await.unwrap();
    assert_eq!(github.sent()[0].target(), "/repos/acme/app/actions/runs?branch=agent%2Fci%20scope&per_page=20");
    let summary: Vec<Value> = runs.as_array().unwrap().iter().map(|run| json!([run["id"], run["status"], run["conclusion"], run["trigger"]])).collect();
    assert_eq!(summary, [json!(["582", "running", null, "branch"]), json!(["579", "failed", "timed_out", "change"])]);
    assert_eq!(runs[1]["durationSeconds"], 600);
}

#[tokio::test]
async fn a_commits_runs_are_looked_up_by_commit_every_page_of_them() {
    let page = |from: usize, count: usize| -> Vec<Value> { (0..count).map(|ix| json!({ "id": from + ix, "name": "CI", "head_sha": "c0ffee1", "status": "completed", "conclusion": "success", "event": "pull_request" })).collect() };
    let github = by_path(move |path| match path {
        "/repos/acme/app/actions/runs?head_sha=c0ffee1&per_page=100&page=1" => (200, json!({ "total_count": 130, "workflow_runs": page(1, 100) })),
        "/repos/acme/app/actions/runs?head_sha=c0ffee1&per_page=100&page=2" => (200, json!({ "total_count": 130, "workflow_runs": page(101, 30) })),
        _ => (500, json!({})),
    });
    let runs = call(&github, "ci.commitRuns", json!(["acme/app", "c0ffee1"])).await.unwrap();
    let runs = runs.as_array().unwrap();
    assert_eq!(runs.len(), 130);
    assert!(runs.iter().all(|run| run["sha"] == "c0ffee1" && run["trigger"] == "change"));
    assert_eq!(github.sent().len(), 2);
}

#[tokio::test]
async fn a_runs_detail_has_its_jobs_and_steps_and_a_log_that_cannot_be_read_says_why() {
    let github = by_path(|path| {
        if path == "/repos/acme/app/actions/runs/581" {
            return (200, json!({ "id": 581, "name": "Checks", "run_number": 581, "head_sha": "9fa23c1", "status": "completed", "conclusion": "failure", "event": "push" }));
        }
        if path.starts_with("/repos/acme/app/actions/runs/581/jobs") {
            return (
                200,
                json!({ "jobs": [
                    { "id": 1, "name": "Build", "status": "completed", "conclusion": "success", "steps": [{ "name": "Compile", "status": "completed", "conclusion": "success" }] },
                    { "id": 2, "name": "Tests", "status": "completed", "conclusion": "failure", "steps": [{ "name": "Run suite", "status": "completed", "conclusion": "failure", "started_at": "2026-11-20T02:19:00Z" }] },
                    { "id": 3, "name": "Old", "status": "completed", "conclusion": "success", "steps": [] },
                ] }),
            );
        }
        match path {
            "/repos/acme/app/actions/jobs/1/logs" => (200, json!("00:00:02 $ cargo build")),
            "/repos/acme/app/actions/jobs/2/logs" => (403, json!({})),
            _ => (410, json!({})),
        }
    });
    let detail = call(&github, "ci.run", json!(["acme/app", "581"])).await.unwrap();
    assert_eq!(detail["run"]["status"], "failed");
    let jobs: Vec<Value> = detail["jobs"].as_array().unwrap().iter().map(|job| json!([job["name"], job["status"], job["logState"]])).collect();
    assert_eq!(jobs, [json!(["Build", "passed", "ok"]), json!(["Tests", "failed", "denied"]), json!(["Old", "passed", "expired"])]);
    assert_eq!(detail["jobs"][1]["steps"][0]["status"], "failed");
    assert_eq!(detail["jobs"][0]["log"], "00:00:02 $ cargo build");
}

#[tokio::test]
async fn without_a_token_ci_is_a_connection_problem_a_rejected_one_says_so_and_a_refused_read_is_denied() {
    let github = FakeGitHub::new(|sent| (if sent.url.contains("denied") { 403 } else { 401 }, json!({})));
    let nobody = Fixed(None);
    let err = forge(&github, &nobody).call("ci.runs", &[json!("acme/app"), json!("b"), Value::Null]).await.unwrap_err();
    assert_eq!(err.state.as_deref(), Some("no_connection"));
    let err = call(&github, "ci.head", json!(["acme/app", "main"])).await.unwrap_err();
    assert_eq!(err.state.as_deref(), Some("no_connection"));
    let err = call(&github, "ci.runs", json!(["acme/denied", "b", null])).await.unwrap_err();
    assert_eq!(err.state.as_deref(), Some("denied"));
}

#[test]
fn deployment_statuses_map_to_the_shared_record_states() {
    assert_eq!(deployment_state(Some("success")), "success");
    assert_eq!(deployment_state(Some("error")), "failure");
    assert_eq!(deployment_state(Some("in_progress")), "pending");
    assert_eq!(deployment_state(None), "pending");
}

#[tokio::test]
async fn signals_gather_deployments_workflows_tags_releases_and_hosting_config() {
    let github = FakeGitHub::new(|sent| {
        let path = sent.target();
        let path = path.as_str();
        if path.starts_with("/repos/acme/app/branches") {
            return (200, json!([{ "name": "main" }, { "name": "staging" }]));
        }
        if path == "/repos/acme/app/environments" {
            return (200, json!({ "environments": [{ "name": "production" }] }));
        }
        if path.starts_with("/repos/acme/app/deployments/1/statuses") {
            return (200, json!([{ "state": "success", "environment_url": "https://app.test" }]));
        }
        if path.starts_with("/repos/acme/app/deployments") {
            return (200, json!([{ "id": 1, "sha": "abc", "ref": "main", "environment": "production", "created_at": "2026-11-10T10:00:00Z" }]));
        }
        if path.starts_with("/repos/acme/app/tags") {
            return (200, json!([{ "name": "v1.0.0", "commit": { "sha": "abc" } }]));
        }
        if path.starts_with("/repos/acme/app/commits/") {
            return (200, json!({ "commit": { "committer": { "date": "2026-11-09T00:00:00Z" } } }));
        }
        if path.starts_with("/repos/acme/app/releases") {
            return (200, json!([{ "tag_name": "v1.0.0", "published_at": "2026-11-09T01:00:00Z" }]));
        }
        if path == "/repos/acme/app/contents/.github/workflows" {
            return (200, json!([{ "name": "deploy.yml", "path": ".github/workflows/deploy.yml", "type": "file" }]));
        }
        if path == "/repos/acme/app/contents/.github/workflows/deploy.yml" {
            assert_eq!(sent.header("accept"), Some("application/vnd.github.raw+json"));
            return (200, json!("name: Deploy\n"));
        }
        if path == "/repos/acme/app/contents" {
            return (200, json!([{ "name": "fly.toml", "type": "file" }, { "name": "README.md", "type": "file" }]));
        }
        (404, json!({}))
    });
    let signals = call(&github, "deployments.signals", json!(["acme/app", "main"])).await.unwrap();
    assert_eq!(signals["branches"], json!(["main", "staging"]));
    assert_eq!(signals["environments"], json!(["production"]));
    assert_eq!(signals["deployments"][0]["state"], "success");
    assert_eq!(signals["deployments"][0]["url"], "https://app.test");
    assert_eq!(signals["workflows"][0]["content"], "name: Deploy\n");
    assert_eq!(signals["tags"][0]["date"], "2026-11-09T00:00:00Z");
    assert_eq!(signals["releases"][0]["tag"], "v1.0.0");
    assert_eq!(signals["configFiles"], json!(["fly.toml"]));
    let parsed: crate::domain::environment_detection::DeploymentSignals = serde_json::from_value(signals).unwrap();
    assert_eq!(parsed.default_branch, "main");
}

#[tokio::test]
async fn a_repository_with_no_deployments_reads_as_empty_and_no_connection_says_so() {
    let github = FakeGitHub::always(404, json!({}));
    let empty = call(&github, "deployments.signals", json!(["acme/app", "main"])).await.unwrap();
    assert_eq!(empty["deployments"], json!([]));
    assert_eq!(empty["workflows"], json!([]));
    let nobody = Fixed(None);
    let err = forge(&github, &nobody).call("deployments.deployments", &[json!("acme/app"), Value::Null]).await.unwrap_err();
    assert!(err.message.contains("not connected"), "{}", err.message);
}

fn credential() -> Credential {
    Credential { token: "gho_test".into(), api_base_url: API.into() }
}

fn repository(full_name: &str, description: &str) -> Value {
    let (owner, name) = full_name.split_once('/').unwrap();
    json!({ "full_name": full_name, "name": name, "owner": { "login": owner }, "private": true, "default_branch": "main", "description": description, "html_url": format!("https://github.com/{full_name}") })
}

#[tokio::test]
async fn repository_discovery_pages_the_accounts_list_and_filters_before_returning_it() {
    let first: Vec<Value> = (0..100).map(|index| repository(&format!("acme/repo-{index:03}"), "")).collect();
    let github = FakeGitHub::new(move |sent| {
        assert_eq!(sent.header("authorization"), Some("Bearer gho_test"));
        if sent.url.contains("page=1&") {
            (200, Value::Array(first.clone()))
        } else {
            (200, json!([repository("acme/billing", "Invoices and payments"), repository("acme/web", "The billing dashboard"), repository("acme/billing", "duplicate")]))
        }
    });
    let all = repos::list(&github, &credential(), None, None).await.unwrap();
    assert_eq!(all.repositories.len(), 102);
    assert!(!all.truncated);
    assert_eq!(github.urls()[0], "https://api.github.com/user/repos?per_page=100&page=1&sort=full_name&direction=asc");

    let found = repos::list(&github, &credential(), Some("BILLING"), None).await.unwrap();
    let names: Vec<&str> = found.repositories.iter().map(|repository| repository.full_name.as_str()).collect();
    assert_eq!(names, ["acme/billing", "acme/web"], "matches the name or the description, each once");

    let capped = repos::list(&github, &credential(), None, Some(5)).await.unwrap();
    assert_eq!((capped.repositories.len(), capped.truncated), (5, true));

    let refused = FakeGitHub::always(401, json!({ "message": "Bad credentials" }));
    let err = repos::list(&refused, &credential(), None, None).await.unwrap_err();
    assert!(err.auth);
    assert!(err.message.contains("Reconnect GitHub"), "{}", err.message);
}

#[tokio::test]
async fn repository_creation_posts_to_the_user_or_the_organization_and_reports_githubs_own_reason() {
    let github = FakeGitHub::new(|sent| match (sent.method.as_str(), sent.path().as_str()) {
        ("GET", "/user") => (200, json!({ "login": "octo" })),
        ("POST", "/orgs/acme/repos") => (201, repository("acme/new", "")),
        ("POST", "/user/repos") => (422, json!({ "message": "Repository creation failed.", "errors": [{ "message": "name already exists on this account" }] })),
        _ => (404, json!({})),
    });
    let input = |owner: &str| NewRepository::from_input(&json!({ "owner": owner, "name": "new", "visibility": "private" }));
    let created = repos::create(&github, &credential(), &input("acme")).await.unwrap();
    assert_eq!(created.full_name, "acme/new");
    let posted = github.sent().into_iter().find(|sent| sent.method == "POST").unwrap();
    assert_eq!(posted.body, json!({ "name": "new", "private": true, "auto_init": false }));

    let err = repos::create(&github, &credential(), &input("OCTO")).await.unwrap_err();
    assert_eq!(err.message, "GitHub rejected the request: Repository creation failed. (name already exists on this account)");
}

#[tokio::test]
async fn the_owners_a_repository_can_be_created_under_are_the_login_then_its_organisations() {
    let github = FakeGitHub::new(|sent| match sent.path().as_str() {
        "/user" => (200, json!({ "login": "octo" })),
        _ => (200, json!([{ "login": "acme" }, { "login": "octo" }, { "login": "" }, { "login": "globex" }])),
    });
    assert_eq!(repos::owners(&github, &credential()).await.unwrap(), ["octo", "acme", "globex"]);
}

#[tokio::test]
async fn a_rate_limited_request_says_when_to_retry() {
    struct Limited;
    impl Http for Limited {
        fn send<'a>(&'a self, _request: Request) -> BoxFuture<'a, Result<Reply, String>> {
            let reply = Reply { status: 403, body: json!({ "message": "API rate limit exceeded" }).to_string(), headers: vec![("x-ratelimit-remaining".into(), "0".into()), ("x-ratelimit-reset".into(), "1800000000".into())] };
            Box::pin(async move { Ok(reply) })
        }
    }
    let err = api_request(&Limited, &credential(), "/user", "GET", None).await.unwrap_err();
    assert_eq!(err.message, "GitHub API rate limit reached; retry after 2027-01-15T08:00:00.000Z");
    assert!(!err.auth);
}

#[test]
fn config_parses_owner_and_name_and_reads_its_settings() {
    let config = parse_config(&json!({ "repository": "acme/web", "token": " ghp_x ", "excludeLabels": ["wontfix", "WontFix", " "], "maxIssues": 99999, "conflictPolicy": "remote" }), &Env::default()).unwrap();
    assert_eq!((config.owner.as_str(), config.repo.as_str(), config.token.as_str()), ("acme", "web", "ghp_x"));
    assert_eq!(config.exclude_labels, ["wontfix"]);
    assert_eq!(config.max_issues, 5000.0);
    assert_eq!(config.conflict_policy, "remote");
    assert!(config.import_issues && config.export_tasks && config.auto_start);
    assert_eq!(parse_config(&json!({ "repository": "acme" }), &Env::default()).unwrap_err(), "GitHub repository must be written as \"owner/name\"");
    let from_env = parse_config(&json!("{\"owner\":\"a\",\"repo\":\"b\"}"), &Env::of(&[("GITHUB_TOKEN", "ghp_env"), ("GITHUB_CLIENT_ID", "cid")])).unwrap();
    assert_eq!((from_env.token.as_str(), from_env.oauth_available, from_env.max_issues), ("ghp_env", true, 1000.0));
}

#[test]
fn auth_messages_redact_token_shaped_values() {
    let message = reauthorization_message(Some("Bad credentials for ghp_abcdefghijklmnop and Bearer abc.def"));
    assert!(!message.contains("ghp_"));
    assert!(!message.contains("abc.def"));
    assert!(message.contains("[redacted]"));
    assert_eq!(redact_secrets("github_pat_11ABC_x is set"), "[redacted] is set");
    assert_eq!(reauthorization_message(None), "GitHub rejected the saved credential. Reconnect GitHub to authorize this project again.");
}

#[test]
fn oauth_settings_require_a_client_id_and_derive_the_web_host_from_the_api_base() {
    assert!(parse_oauth_settings(&Env::default(), None).unwrap_err().contains("GITHUB_OAUTH_CLIENT_ID"));
    let settings = parse_oauth_settings(&Env::of(&[("GITHUB_OAUTH_CLIENT_ID", "Iv1.abc")]), None).unwrap();
    assert_eq!((settings.client_id.as_str(), settings.scope.as_str(), settings.base_url.as_str()), ("Iv1.abc", "repo workflow read:packages", "https://github.com"));
    assert_eq!(parse_oauth_settings(&Env::of(&[("GITHUB_CLIENT_ID", "x")]), Some("https://ghe.acme.test/api/v3/")).unwrap().base_url, "https://ghe.acme.test");
    assert_eq!(oauth_base_url(Some("https://api.github.com/")), "https://github.com");
    assert_eq!(oauth_base_url(None), "https://github.com");
    assert_eq!(requested_scopes(&Env::of(&[("GITHUB_OAUTH_SCOPE", "repo, read:org")])), ["repo", "read:org"]);
}

#[test]
fn missing_scopes_names_requested_scopes_a_connection_was_not_granted() {
    let scopes = |list: &[&str]| list.iter().map(|scope| scope.to_string()).collect::<Vec<_>>();
    let none: Vec<String> = Vec::new();
    let env = Env::default();
    assert_eq!(missing_scopes(&scopes(&["repo", "workflow"]), &env), ["read:packages"]);
    assert_eq!(missing_scopes(&scopes(&["repo", "workflow", "read:packages"]), &env), none);
    assert_eq!(missing_scopes(&scopes(&["repo", "workflow", "write:packages"]), &env), none);
    assert_eq!(missing_scopes(&[], &env), none);
    assert_eq!(missing_scopes(&scopes(&["repo"]), &Env::of(&[("GITHUB_OAUTH_SCOPE", "repo")])), none);
    assert_eq!(missing_scopes(&scopes(&["public_repo"]), &Env::of(&[("GITHUB_OAUTH_SCOPE", "repo,read:org")])), ["repo", "read:org"]);
    assert_eq!(missing_scopes(&scopes(&["admin:org"]), &Env::of(&[("GITHUB_OAUTH_SCOPE", "read:org")])), none);
}

fn png() -> String {
    use base64::Engine;
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(b"\x89PNG fake image bytes"))
}

fn context() -> Value {
    json!({
        "reportedAt": "2026-11-11T10:00:00.000Z",
        "view": { "name": "workspace", "label": "Engineering", "route": "engineering/workstream/ws_1", "url": "autopilot://engineering/workstream/ws_1" },
        "selection": {
            "projectFilter": "prj_1",
            "project": { "id": "prj_1", "name": "Notes API" },
            "workstream": { "id": "ws_1", "title": "Fix | pagination", "status": "running", "branch": "ap/fix-pagination" },
            "projectTask": null,
        },
        "app": { "commit": "ca51f63abcdef0123456789", "branch": "main", "startedAt": "2026-11-11T09:00:00.000Z", "shell": "tauri", "desktopPlatform": "darwin" },
        "runtime": {
            "connection": "live",
            "runtimesOnline": 1,
            "runtimes": [{ "name": "local", "status": "online", "activeRuns": 2, "os": "darwin" }],
            "harnesses": [{ "id": "opencode", "name": "OpenCode", "status": "ready", "version": "1.2.3" }],
            "uiStall": null,
        },
        "environment": { "userAgent": "Mozilla/5.0 Test", "platform": "MacIntel", "language": "en-GB", "viewport": "1440x900", "pixelRatio": 2, "timeZone": "Europe/London" },
        "errors": [{ "at": "2026-11-11T09:59:00.000Z", "kind": "error", "message": "TypeError: x is undefined", "stack": "at render (App.tsx:1)\n```nested```" }],
    })
}

fn with(mut base: Value, key: &str, value: Value) -> Value {
    base[key] = value;
    base
}

fn failing_call() -> Value {
    json!({
        "surface": "canvas",
        "surfaceId": "pchat_1",
        "callerKind": "canvas",
        "toolId": "autopilot.canvas.capture",
        "command": "autopilot tool autopilot.canvas.capture '{}'",
        "error": "No checkout of this project is recorded on ws_0123456789 at 2026-11-20T10:00:00.000Z",
    })
}

#[test]
fn the_body_carries_the_marker_the_description_and_the_screen_context() {
    let body = build_body("Clicking **Run** does nothing.", &context(), Some("https://img/x.png"), &[]);
    assert!(body.starts_with(BUG_REPORT_MARKER));
    for expected in [
        "### Description\n\nClicking **Run** does nothing.",
        "![Screenshot of the reported screen](https://img/x.png)",
        "| **View** | Engineering (`workspace`) |",
        "Fix \\| pagination (`ws_1`) · running",
        "`ca51f63abcde` on `main`",
        "Tauri desktop app (darwin)",
        "local (online, 2 active runs, darwin)",
        "OpenCode 1.2.3 (ready)",
        "### Recent client errors (1)",
        "````text\n",
        "Raw context (JSON)",
        "Filed from the Autopilot app",
        "| **Computer** | — |",
    ] {
        assert!(body.contains(expected), "missing {expected:?} in\n{body}");
    }
}

#[test]
fn an_empty_description_no_screenshot_and_no_errors_still_read_cleanly() {
    let body = build_body("  ", &with(context(), "errors", json!([])), None, &[]);
    assert!(body.contains("_No description provided._"));
    assert!(!body.contains("### Screenshot"));
    assert!(body.contains("_None recorded in this session._"));
    let mut native = context();
    native["app"]["shell"] = json!("native");
    assert!(build_body("x", &native, None, &[]).contains("Native app (GPUI) (darwin)"));
}

#[test]
fn the_body_stays_under_githubs_limit_when_the_context_is_huge() {
    let errors: Vec<Value> = (0..20).map(|i| json!({ "at": "2026-11-11T09:59:00.000Z", "kind": "console.error", "message": "x".repeat(2000), "stack": i.to_string().repeat(4000) })).collect();
    let body = build_body(&"y".repeat(20_000), &with(context(), "errors", json!(errors)), None, &[]);
    assert!(body.encode_utf16().count() <= 65_536, "body is {} chars", body.len());
    assert!(body.contains("Filed from the Autopilot app"));
}

#[test]
fn bug_report_options_default_to_the_autopilot_repository_and_no_dry_run() {
    assert_eq!(options_from_env(None, None, BugReportStore::default()), super::bug_report::BugReportOptions { repository: "kadima-tech/autopilot".into(), dry_run: false, store: BugReportStore::default() });
    assert_eq!(options_from_env(Some("acme/app"), Some("1"), store()), super::bug_report::BugReportOptions { repository: "acme/app".into(), dry_run: true, store: store() });
}

#[test]
fn the_body_names_the_computer_the_user_was_on_and_its_runtime() {
    let computer = json!({ "name": "Sam's MacBook Pro", "machineId": "mach_abc", "host": "sam-mbp", "runtime": { "id": "rt_macbook", "name": "Sam's MacBook Pro", "status": "online" } });
    let body = build_body("x", &with(context(), "computer", computer), None, &[]);
    assert!(body.contains("| **Computer** | Sam's MacBook Pro · runtime `rt_macbook` · online · machine `mach_abc` · host `sam-mbp` |"), "{body}");
    let bare = build_body("x", &with(context(), "computer", json!({ "name": "Laptop", "machineId": null, "host": null, "runtime": null })), None, &[]);
    assert!(bare.contains("| **Computer** | Laptop · no runtime on this computer |"));
}

#[test]
fn a_report_from_a_failing_call_names_surface_caller_tool_and_the_full_error() {
    let body = build_body("x", &with(context(), "failingCall", failing_call()), None, &[]);
    assert!(body.contains("### Failing call"));
    assert!(body.contains("| **Surface** | `canvas` (`pchat_1`) |"));
    assert!(body.contains("| **Caller** | Canvas turn |"));
    assert!(body.contains("| **Tool** | `autopilot.canvas.capture` |"));
    assert!(body.contains(&format!("| **Symptom** | `{}` |", symptom(&failing_call()))));
    assert!(body.contains(failing_call()["error"].as_str().unwrap()));
}

#[test]
fn the_symptom_key_ignores_ids_times_and_numbers_but_not_the_tool_or_caller() {
    let key = symptom(&failing_call());
    assert!(regex::Regex::new("^sym_[0-9a-f]{12}$").unwrap().is_match(&key), "{key}");
    let mut later = failing_call();
    later["surfaceId"] = json!("pchat_2");
    later["error"] = json!("No checkout of this project is recorded on ws_fedcba9876 at 2026-11-23T08:00:00.000Z");
    assert_eq!(symptom(&later), key);
    assert_ne!(symptom(&with(failing_call(), "toolId", json!("image.add"))), key);
    assert_ne!(symptom(&with(failing_call(), "callerKind", json!("pm"))), key);
}

const REPO: &str = "/repos/kadima-tech/autopilot";

fn routes(table: Vec<(String, u16, Value)>) -> FakeGitHub {
    FakeGitHub::new(move |sent| {
        let key = format!("{} {}", sent.method, sent.path());
        table.iter().find(|(route, ..)| *route == key).map_or((404, json!({ "message": "Not Found" })), |(_, status, body)| (*status, body.clone()))
    })
}

fn route(key: &str, status: u16, body: Value) -> (String, u16, Value) {
    (key.to_string(), status, body)
}

fn created() -> Value {
    json!({ "number": 42, "html_url": "https://github.com/kadima-tech/autopilot/issues/42" })
}

const STORE_URL: &str = "https://autopilot.example/store";

fn store() -> BugReportStore {
    BugReportStore { url: Some(STORE_URL.into()), read_key: None }
}

fn stored_url() -> String {
    format!("{STORE_URL}{STORE_PATH}/shot_1")
}

fn store_post() -> String {
    format!("POST /store{STORE_PATH}")
}

async fn report(github: &FakeGitHub, body: Value) -> Result<Value, (u16, String)> {
    report_as(github, body, Some("ghp_test"), false).await
}

async fn report_as(github: &FakeGitHub, body: Value, token: Option<&str>, dry_run: bool) -> Result<Value, (u16, String)> {
    report_with(github, body, token, dry_run, BugReportStore::default()).await
}

async fn report_with(github: &FakeGitHub, body: Value, token: Option<&str>, dry_run: bool, store: BugReportStore) -> Result<Value, (u16, String)> {
    let deps = BugReportDeps { http: github, repository: "kadima-tech/autopilot".into(), api_base_url: None, dry_run, store, now_iso: "2026-11-11T10:00:00.000Z".into() };
    let token = token.map(str::to_string);
    file(&body, &deps, async move { token }).await.map_err(|err| super::bug_report::failure_message(&err, "kadima-tech/autopilot"))
}

fn sent_to<'a>(github: &'a [Sent], method: &str, path: &str) -> Option<&'a Sent> {
    github.iter().find(|sent| sent.method == method && sent.path() == path)
}

#[tokio::test]
async fn filing_a_report_stores_the_screenshot_privately_and_links_it_from_a_labelled_issue() {
    let github = routes(vec![
        route(&format!("GET {REPO}/labels/bug"), 200, json!({ "name": "bug" })),
        route(&store_post(), 201, json!({ "id": "shot_1", "url": stored_url() })),
        route(&format!("POST {REPO}/issues"), 200, created()),
    ]);
    let filed = report_with(&github, json!({ "title": "Run button is dead", "description": "Nothing happens", "context": context(), "screenshot": png() }), Some("ghp_test"), false, store()).await.unwrap();
    assert_eq!(filed["issue"], json!({ "number": 42, "url": "https://github.com/kadima-tech/autopilot/issues/42" }));
    assert_eq!(filed["warnings"], json!([]));
    assert_eq!(filed["screenshotUrl"], stored_url());

    let sent = github.sent();
    let submitted = sent.iter().find(|sent| sent.url == format!("{STORE_URL}{STORE_PATH}")).unwrap();
    assert_eq!(submitted.body, json!({ "repository": "kadima-tech/autopilot", "title": "Run button is dead", "reportedAt": context()["reportedAt"], "image": png() }));
    assert_eq!(submitted.headers.iter().find(|(name, _)| *name == "authorization"), None, "the GitHub token goes only to GitHub");
    assert!(!sent.iter().any(|sent| sent.path().contains("/git/")), "nothing is written to the public repository");
    let issue = &sent_to(&sent, "POST", &format!("{REPO}/issues")).unwrap().body;
    assert_eq!(issue["title"], "Run button is dead");
    assert_eq!(issue["labels"], json!(["bug"]));
    let body = issue["body"].as_str().unwrap();
    assert!(body.contains(BUG_REPORT_MARKER));
    assert!(body.contains(&format!("![Screenshot of the reported screen]({})", stored_url())));
    assert!(body.contains("Stored privately"));
    assert!(!body.contains("data:image"));
}

#[tokio::test]
async fn without_a_configured_store_the_issue_is_filed_without_the_screenshot_and_says_why() {
    let github = routes(vec![route(&format!("GET {REPO}/labels/bug"), 200, json!({ "name": "bug" })), route(&format!("POST {REPO}/issues"), 200, created())]);
    let filed = report(&github, json!({ "title": "t", "context": context(), "screenshot": png() })).await.unwrap();
    assert_eq!(filed["screenshotUrl"], Value::Null);
    let warning = filed["warnings"][0].as_str().unwrap();
    assert!(warning.contains("could not be stored privately") && warning.contains("AUTOPILOT_BUG_REPORT_STORE_URL"), "{warning}");
    let calls: Vec<String> = github.sent().iter().map(|sent| format!("{} {}", sent.method, sent.path())).collect();
    assert_eq!(calls, vec![format!("GET {REPO}/labels/bug"), format!("POST {REPO}/issues")], "the screenshot goes nowhere else");
}

#[tokio::test]
async fn a_missing_bug_label_is_created_and_if_that_fails_the_issue_is_filed_without_it() {
    let with_label = routes(vec![route(&format!("POST {REPO}/labels"), 201, json!({ "name": "bug" })), route(&format!("POST {REPO}/issues"), 200, created())]);
    report(&with_label, json!({ "title": "t", "context": context() })).await.unwrap();
    let sent = with_label.sent();
    assert_eq!(sent_to(&sent, "POST", &format!("{REPO}/labels")).unwrap().body["name"], "bug");
    assert_eq!(sent_to(&sent, "POST", &format!("{REPO}/issues")).unwrap().body["labels"], json!(["bug"]));

    let no_label = routes(vec![route(&format!("POST {REPO}/labels"), 403, json!({ "message": "Must have admin rights to Repository." })), route(&format!("POST {REPO}/issues"), 200, created())]);
    let filed = report(&no_label, json!({ "title": "t", "context": context() })).await.unwrap();
    assert_eq!(sent_to(&no_label.sent(), "POST", &format!("{REPO}/issues")).unwrap().body.get("labels"), None);
    assert!(filed["warnings"][0].as_str().unwrap().contains("label could not be applied"));
}

#[tokio::test]
async fn a_failed_or_untrustworthy_store_answer_still_files_the_issue_without_the_screenshot() {
    for (status, answer) in [
        (503, json!({ "error": "bucket unavailable" })),
        (201, json!({ "id": "shot_1", "url": format!("https://elsewhere.example{STORE_PATH}/shot_1") })),
        (201, json!({ "url": stored_url() })),
    ] {
        let github = routes(vec![route(&format!("GET {REPO}/labels/bug"), 200, json!({ "name": "bug" })), route(&store_post(), status, answer), route(&format!("POST {REPO}/issues"), 200, created())]);
        let filed = report_with(&github, json!({ "title": "t", "context": context(), "screenshot": png() }), Some("t"), false, store()).await.unwrap();
        assert_eq!(filed["screenshotUrl"], Value::Null);
        assert!(filed["warnings"][0].as_str().unwrap().contains("screenshot could not be stored privately"));
        assert!(!sent_to(&github.sent(), "POST", &format!("{REPO}/issues")).unwrap().body["body"].as_str().unwrap().contains("### Screenshot"));
    }
}

#[tokio::test]
async fn invalid_input_is_refused_and_never_reaches_github() {
    let github = routes(vec![]);
    let (status, message) = report(&github, json!({ "title": "  ", "context": context() })).await.unwrap_err();
    assert_eq!(status, 400);
    assert!(message.to_lowercase().contains("title"), "{message}");
    assert_eq!(report(&github, json!({ "title": "t", "context": context(), "screenshot": "data:text/html;base64,PGgxPg==" })).await.unwrap_err().0, 400);
    assert_eq!(report(&github, json!({ "title": "t" })).await.unwrap_err().0, 400);
    assert!(github.sent().is_empty());
}

#[tokio::test]
async fn github_failures_and_a_missing_credential_come_back_readable_and_without_secrets() {
    let github = routes(vec![route(&format!("GET {REPO}/labels/bug"), 200, json!({ "name": "bug" })), route(&format!("POST {REPO}/issues"), 422, json!({ "message": "Validation Failed for ghp_abcdefghijklmnop" }))]);
    let (status, message) = report(&github, json!({ "title": "t", "context": context() })).await.unwrap_err();
    assert_eq!(status, 502);
    assert!(message.contains("Validation Failed") && !message.contains("ghp_"), "{message}");

    let unauthorized = routes(vec![route(&format!("GET {REPO}/labels/bug"), 200, json!({})), route(&format!("POST {REPO}/issues"), 401, json!({ "message": "Bad credentials" }))]);
    let (status, message) = report(&unauthorized, json!({ "title": "t", "context": context() })).await.unwrap_err();
    assert_eq!(status, 502);
    assert!(message.contains("rejected the API's credential for kadima-tech/autopilot"), "{message}");

    let (status, message) = report_as(&routes(vec![]), json!({ "title": "t", "context": context() }), None, false).await.unwrap_err();
    assert_eq!(status, 502);
    assert!(message.contains("GITHUB_TOKEN"));
}

#[tokio::test]
async fn a_dry_run_returns_the_body_and_makes_no_github_calls() {
    let github = routes(vec![]);
    let deps = BugReportDeps { http: &github, repository: "kadima-tech/autopilot".into(), api_base_url: None, dry_run: true, store: store(), now_iso: String::new() };
    let filed = file(&json!({ "title": "t", "description": "d", "context": context(), "screenshot": png() }), &deps, async { panic!("a dry run resolves no token") }).await.unwrap();
    assert_eq!(filed["dryRun"], true);
    assert_eq!(filed["issue"], Value::Null);
    assert!(filed["body"].as_str().unwrap().starts_with(BUG_REPORT_MARKER));
    assert!(github.sent().is_empty());
}

#[tokio::test]
async fn a_still_fails_report_links_the_earlier_issues_and_their_pull_requests() {
    let github = routes(vec![
        route("GET /search/issues", 200, json!({ "items": [{ "number": 583 }, { "number": 573 }, { "number": 590, "pull_request": {} }] })),
        route(&format!("GET {REPO}/issues/573"), 200, json!({ "number": 573, "title": "Capture fails", "state": "closed", "html_url": "https://github.com/kadima-tech/autopilot/issues/573" })),
        route(
            &format!("GET {REPO}/issues/573/timeline"),
            200,
            json!([
                { "event": "labeled" },
                { "event": "cross-referenced", "source": { "type": "issue", "issue": { "number": 580, "title": "Fix capture", "state": "closed", "html_url": "https://github.com/kadima-tech/autopilot/pull/580", "pull_request": { "merged_at": "2026-11-21T00:00:00Z" } } } },
                { "event": "cross-referenced", "source": { "type": "issue", "issue": { "number": 575, "title": "Mention", "state": "open", "html_url": "x" } } },
            ]),
        ),
        route(&format!("GET {REPO}/issues/583"), 200, json!({ "number": 583, "title": "Capture still fails", "state": "closed", "html_url": "https://github.com/kadima-tech/autopilot/issues/583" })),
        route(&format!("GET {REPO}/issues/583/timeline"), 200, json!([])),
        route(&format!("GET {REPO}/labels/bug"), 200, json!({ "name": "bug" })),
        route(&format!("POST {REPO}/issues"), 201, created()),
    ]);
    let filed = report(&github, json!({ "title": "Capture still fails", "context": with(context(), "failingCall", failing_call()), "earlierIssues": [573] })).await.unwrap();
    let sent = github.sent();
    let search = sent.iter().find(|sent| sent.path() == "/search/issues").unwrap();
    let query = url::Url::parse(&search.url).unwrap().query_pairs().find(|(key, _)| key == "q").map(|(_, value)| value.to_string()).unwrap();
    assert_eq!(query, format!("repo:kadima-tech/autopilot is:issue \"{}\"", symptom(&failing_call())));
    let numbers: Vec<i64> = filed["earlier"].as_array().unwrap().iter().map(|attempt| attempt["number"].as_i64().unwrap()).collect();
    assert_eq!(numbers, [573, 583], "named first, then found, each once; pull requests in the results are skipped");
    assert_eq!(filed["earlier"][0]["pullRequests"], json!([{ "number": 580, "url": "https://github.com/kadima-tech/autopilot/pull/580", "title": "Fix capture", "state": "merged" }]));
    let body = sent_to(&sent, "POST", &format!("{REPO}/issues")).unwrap().body["body"].as_str().unwrap().to_string();
    assert!(body.contains("### Earlier attempts"));
    assert!(body.contains("[#573](https://github.com/kadima-tech/autopilot/issues/573) Capture fails (closed)"));
    assert!(body.contains("Pull requests: [#580](https://github.com/kadima-tech/autopilot/pull/580) Fix capture (merged)"));
    assert!(regex::Regex::new(r"\[#583\][^\n]*\n  - Pull requests: none linked").unwrap().is_match(&body));
}

#[tokio::test]
async fn an_earlier_issue_that_cannot_be_read_is_still_linked_with_a_warning() {
    let github = routes(vec![route(&format!("GET {REPO}/labels/bug"), 200, json!({ "name": "bug" })), route(&format!("POST {REPO}/issues"), 201, created())]);
    let filed = report(&github, json!({ "title": "t", "context": context(), "earlierIssues": [12] })).await.unwrap();
    assert_eq!(filed["earlier"], json!([{ "number": 12, "url": "", "title": "", "state": "", "pullRequests": [] }]));
    assert!(filed["warnings"].as_array().unwrap().iter().any(|warning| warning.as_str().unwrap().contains("Issue #12 could not be read")));
    assert!(!github.sent().iter().any(|sent| sent.path() == "/search/issues"), "no failing call, no search");
}

#[test]
fn a_report_error_is_a_400_for_the_request_and_a_502_for_github() {
    assert_eq!(super::bug_report::failure_message(&BugReportError::Input("bad".into()), "r"), (400, "bad".to_string()));
}

fn release(build: i64) -> Value {
    let asset = format!("Autopilot-0.1.{build}-macos-arm64.zip");
    let facts = json!({ "version": format!("0.1.{build}"), "build": build, "commit": format!("c{build}"), "asset": asset, "sha256": "a".repeat(64) });
    json!({
        "tag_name": format!("dev-{build}"),
        "prerelease": true,
        "draft": false,
        "html_url": format!("https://github.com/kadima-tech/autopilot/releases/tag/dev-{build}"),
        "published_at": "2026-11-22T10:00:00Z",
        "body": format!("Dev build.\n\n{DEV_BUILD_MARKER}{facts} -->"),
        "assets": [{ "id": 1000 + build, "name": asset, "size": 1234 }],
    })
}

#[test]
fn a_dev_build_is_a_prerelease_with_the_marker_a_checksum_and_its_asset() {
    assert_eq!(parse_dev_build(&release(3)).unwrap()["build"], 3);
    assert_eq!(parse_dev_build(&release(3)).unwrap()["asset"]["id"], 1003);
    assert_eq!(parse_dev_build(&with(release(3), "prerelease", json!(false))), None, "a stable release is not a dev build");
    assert_eq!(parse_dev_build(&with(release(3), "draft", json!(true))), None);
    assert_eq!(parse_dev_build(&with(release(3), "tag_name", json!("v1.0.0"))), None);
    assert_eq!(parse_dev_build(&with(release(3), "body", json!("no marker"))), None);
    assert_eq!(parse_dev_build(&with(release(3), "assets", json!([]))), None, "the named asset must be attached");
    assert_eq!(parse_dev_build(&with(release(3), "body", json!(format!("{DEV_BUILD_MARKER}{{\"build\":3,\"asset\":\"x.zip\",\"sha256\":\"nope\"}} -->")))), None);
}

#[test]
fn the_newest_dev_build_is_the_highest_build_number_not_the_first_listed() {
    let newest = newest_dev_build(&[release(4), release(9), release(7), json!({ "tag_name": "v2", "prerelease": false })]).unwrap();
    assert_eq!((newest["build"].as_i64(), newest["version"].as_str(), newest["commit"].as_str()), (Some(9), Some("0.1.9"), Some("c9")));
    assert_eq!(newest_dev_build(&[]), None);
}

#[tokio::test]
async fn the_newest_build_is_read_from_the_repositorys_releases() {
    let github = FakeGitHub::always(200, json!([release(5), release(6)]));
    let config = super::app_releases::config(Some("ghp_test".into()), "acme/app").unwrap();
    let answer = super::app_releases::latest_dev_build(&github, &config).await.unwrap();
    assert_eq!(answer["release"]["build"], 6);
    assert_eq!(answer["release"]["sha256"], "a".repeat(64));
    assert_eq!(answer.get("blockedReason"), None, "a run on a worker does not stop for an app update");
    assert!(github.urls()[0].ends_with("/repos/acme/app/releases?per_page=30"));
    assert!(super::app_releases::config(None, "acme/app").unwrap_err().message.contains("no GitHub credential"));
}

#[test]
fn an_asset_is_downloaded_with_the_credential_and_a_failure_names_githubs_status() {
    let config = super::app_releases::config(Some("ghp_test".into()), "acme/app").unwrap();
    let request = asset_request(&config, "1005");
    assert_eq!(request.url, "https://api.github.com/repos/acme/app/releases/assets/1005");
    assert_eq!(request.header_value("accept"), Some("application/octet-stream"));
    assert_eq!(request.header_value("authorization"), Some("Bearer ghp_test"));
    assert_eq!(super::app_releases::download_failure(404, "Not Found"), "GitHub answered 404 for the build download: Not Found");
}

#[test]
fn the_release_repository_defaults_to_autopilots_own_and_can_be_overridden() {
    assert_eq!(repository_from_env(None), "kadima-tech/autopilot");
    assert_eq!(repository_from_env(Some(" me/fork ")), "me/fork");
}

#[tokio::test]
async fn a_pull_request_already_open_on_the_branch_is_adopted_not_duplicated() {
    let open = FakeGitHub::new(|sent| match sent.method.as_str() {
        "GET" => (200, json!([{ "number": 9, "html_url": "https://github.com/acme/app/pull/9", "state": "open" }])),
        _ => (201, json!({ "number": 10, "html_url": "https://github.com/acme/app/pull/10", "state": "open" })),
    });
    let request = json!([{ "repo": { "slug": "acme/app" }, "head": "ws/notes", "base": "main", "title": "Notes" }]);
    let adopted = call(&open, "createChangeRequest", request.clone()).await.unwrap();
    assert_eq!(adopted, json!({ "number": 9, "url": "https://github.com/acme/app/pull/9", "state": "open", "provider": "github" }));
    assert_eq!(open.urls(), ["https://api.github.com/repos/acme/app/pulls?state=open&head=acme%3Aws%2Fnotes"]);

    let none = FakeGitHub::new(|sent| match sent.method.as_str() {
        "GET" => (200, json!([])),
        _ => (201, json!({ "number": 10, "html_url": "https://github.com/acme/app/pull/10", "state": "open" })),
    });
    assert_eq!(call(&none, "createChangeRequest", request).await.unwrap()["number"], 10);
    assert_eq!(none.sent().iter().map(|sent| sent.method.as_str()).collect::<Vec<_>>(), ["GET", "POST"]);
}
