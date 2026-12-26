use std::sync::Mutex;

use serde_json::{json, Value};

use super::ci::{check_status, gitlab_check};
use super::*;

type Sent = (String, String, Value);

type Answer = Box<dyn Fn(&str) -> (u16, Value) + Send + Sync>;

struct FakeGitLab {
    answer: Answer,
    sent: Mutex<Vec<Sent>>,
}

impl FakeGitLab {
    fn new(answer: impl Fn(&str) -> (u16, Value) + Send + Sync + 'static) -> FakeGitLab {
        FakeGitLab { answer: Box::new(answer), sent: Mutex::new(Vec::new()) }
    }

    fn always(status: u16, body: Value) -> FakeGitLab {
        FakeGitLab::new(move |_| (status, body.clone()))
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }

    fn urls(&self) -> Vec<String> {
        self.sent().into_iter().map(|(_, url, _)| url).collect()
    }

    fn api(&self, base: &str) -> GitLab<'_> {
        GitLab { base: base.into(), token: Some("glpat_test".into()), http: self, now_ms: 0.0 }
    }
}

impl Http for FakeGitLab {
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>> {
        assert_eq!(request.token, "glpat_test");
        self.sent.lock().unwrap().push((request.method.to_string(), request.url.clone(), request.body.clone().unwrap_or(Value::Null)));
        let path = request.url.split("/api/v4").nth(1).unwrap_or_default().to_string();
        let (status, body) = (self.answer)(&path);
        let body = match body {
            Value::String(text) => text,
            other => other.to_string(),
        };
        Box::pin(async move { Ok(Reply { status, body }) })
    }
}

const GITLAB: &str = "https://gitlab.com";

#[test]
fn draft_state_is_read_from_the_explicit_flag_or_the_title_prefix() {
    assert!(gitlab_draft(&json!({ "draft": true })));
    assert!(gitlab_draft(&json!({ "work_in_progress": true })));
    assert!(gitlab_draft(&json!({ "title": "Draft: Add notes" })));
    assert!(gitlab_draft(&json!({ "title": "WIP: Add notes" })));
    assert!(gitlab_draft(&json!({ "title": "[Draft] Add notes" })));
    assert!(!gitlab_draft(&json!({ "title": "Add notes" })));
    assert!(!gitlab_draft(&json!({ "title": "Drafting notes" })));
}

#[test]
fn marking_ready_removes_the_draft_marker_from_the_title() {
    assert_eq!(strip_draft_prefix("Draft: Add notes"), "Add notes");
    assert_eq!(strip_draft_prefix("WIP: Add notes"), "Add notes");
    assert_eq!(strip_draft_prefix("(draft) Add notes"), "Add notes");
    assert_eq!(strip_draft_prefix("Draft: [WIP] Add notes"), "Add notes");
    assert_eq!(strip_draft_prefix("Add notes"), "Add notes");
}

#[test]
fn the_host_setting_names_the_api() {
    assert_eq!(base_url(None), "https://gitlab.com");
    assert_eq!(base_url(Some("gitlab.acme.test")), "https://gitlab.acme.test");
    assert_eq!(base_url(Some("http://localhost:8080//")), "http://localhost:8080");
}

#[tokio::test]
async fn a_branch_is_compared_with_its_base_counting_lines_from_the_hunks() {
    let gitlab = FakeGitLab::always(
        200,
        json!({
            "commits": [{ "id": "aaa", "title": "First" }, { "id": "bbb", "title": "Second" }],
            "diffs": [
                { "old_path": "src/a.ts", "new_path": "src/a.ts", "diff": "@@ -1 +1,2 @@\n-a\n+b\n+c\n" },
                { "old_path": "docs/new.md", "new_path": "docs/new.md", "new_file": true, "diff": "@@ -0,0 +1 @@\n+hello\n" },
                { "old_path": "gone.ts", "new_path": "gone.ts", "deleted_file": true, "diff": "@@ -1 +0,0 @@\n-bye\n" },
            ],
            "compare_timeout": false,
            "web_url": "https://gitlab.com/acme/app/-/compare/main...ws/checkout",
        }),
    );
    let comparison = gitlab.api(GITLAB).call("compare", &[json!("https://gitlab.com/acme/app.git"), json!("main"), json!("ws/checkout")]).await.unwrap();
    assert_eq!(gitlab.urls(), ["https://gitlab.com/api/v4/projects/acme%2Fapp/repository/compare?from=main&to=ws%2Fcheckout"]);
    let patch = [
        "diff --git a/src/a.ts b/src/a.ts",
        "--- a/src/a.ts",
        "+++ b/src/a.ts",
        "@@ -1 +1,2 @@",
        "-a",
        "+b",
        "+c",
        "diff --git a/docs/new.md b/docs/new.md",
        "--- /dev/null",
        "+++ b/docs/new.md",
        "@@ -0,0 +1 @@",
        "+hello",
        "diff --git a/gone.ts b/gone.ts",
        "--- a/gone.ts",
        "+++ /dev/null",
        "@@ -1 +0,0 @@",
        "-bye",
    ]
    .join("\n");
    assert_eq!(
        comparison,
        json!({
            "aheadBy": 2,
            "commits": [{ "sha": "bbb", "subject": "Second" }, { "sha": "aaa", "subject": "First" }],
            "truncated": false,
            "url": "https://gitlab.com/acme/app/-/compare/main...ws/checkout",
            "files": [
                { "path": "src/a.ts", "additions": 2, "deletions": 1, "status": "modified" },
                { "path": "docs/new.md", "additions": 1, "deletions": 0, "status": "added" },
                { "path": "gone.ts", "additions": 0, "deletions": 1, "status": "removed" },
            ],
            "patch": patch,
        })
    );
}

#[tokio::test]
async fn a_merged_merge_request_still_lists_its_own_diff() {
    let gitlab = FakeGitLab::always(
        200,
        json!([
            { "old_path": "src/a.ts", "new_path": "src/a.ts", "diff": "@@ -1 +1,2 @@\n-a\n+b\n+c\n" },
            { "old_path": "logo.png", "new_path": "logo.png", "new_file": true, "diff": "" },
        ]),
    );
    let comparison = gitlab.api(GITLAB).call("changeRequestDiff", &[json!("https://gitlab.com/acme/app.git"), json!(7)]).await.unwrap();
    assert_eq!(gitlab.urls(), ["https://gitlab.com/api/v4/projects/acme%2Fapp/merge_requests/7/diffs?per_page=100&page=1"]);
    assert_eq!(comparison["aheadBy"], 0);
    assert_eq!(
        comparison["files"],
        json!([
            { "path": "src/a.ts", "additions": 2, "deletions": 1, "status": "modified" },
            { "path": "logo.png", "additions": 0, "deletions": 0, "status": "added" },
        ])
    );
    assert!(comparison["patch"].as_str().unwrap().contains("+b"));
    assert_eq!(comparison["url"], "https://gitlab.com/acme/app/-/merge_requests/7");
}

#[tokio::test]
async fn a_comparison_that_timed_out_or_left_a_diff_out_is_partial() {
    let args = |head: &str| [json!("https://gitlab.com/acme/app.git"), json!("main"), json!(head)];
    let too_large = FakeGitLab::always(200, json!({ "commits": [{ "id": "aaa", "title": "Big" }], "diffs": [{ "old_path": "huge.json", "new_path": "huge.json", "diff": "", "too_large": true }] }));
    let compared = too_large.api(GITLAB).call("compare", &args("ws/huge")).await.unwrap();
    assert_eq!(compared["truncated"], true);
    assert_eq!(compared["url"], "https://gitlab.com/acme/app/-/compare/main...ws/huge");

    let slow = FakeGitLab::always(200, json!({ "commits": [], "diffs": [], "compare_timeout": true }));
    assert_eq!(slow.api(GITLAB).call("compare", &args("ws/slow")).await.unwrap()["truncated"], true);

    let missing = FakeGitLab::always(404, json!({ "message": "404 Not Found" }));
    let error = missing.api(GITLAB).call("compare", &args("ws/missing")).await.unwrap_err();
    assert_eq!(error.message, "GitLab could not compare main with ws/missing: 404 Not Found");
    assert_eq!(error.name.as_deref(), Some("ForgeRefNotFoundError"), "the workstream says the branch is not pushed yet");
}

#[tokio::test]
async fn a_branchs_files_are_listed_over_every_page() {
    let gitlab = FakeGitLab::new(|path| {
        let page: Vec<Value> = (0..100).map(|index| json!({ "type": "blob", "path": format!("src/{index}.ts") })).collect();
        let last = json!([{ "type": "tree", "path": "ios" }, { "type": "blob", "path": "ios/Podfile" }]);
        (200, if path.contains("&page=1&") { json!(page) } else { last })
    });
    let files = gitlab.api(GITLAB).call("files", &[json!("https://gitlab.com/acme/app.git"), json!("release/2")]).await.unwrap();
    let files = files.as_array().unwrap();
    assert_eq!((files.len(), files.last().unwrap()), (101, &json!("ios/Podfile")), "folders are not files");
    assert_eq!(gitlab.urls()[1], "https://gitlab.com/api/v4/projects/acme%2Fapp/repository/tree?recursive=true&per_page=100&page=2&ref=release%2F2");
}

#[tokio::test]
async fn a_merge_request_is_commented_on_without_closing_it() {
    let gitlab = FakeGitLab::always(200, json!({ "id": 1 }));
    let repo = json!({ "slug": "acme/app", "remoteUrl": "git@gitlab.com:acme/app.git" });
    let answer = gitlab.api(GITLAB).call("commentOnChangeRequest", &[json!({ "repo": repo, "number": 7, "body": "Please remove the FIXME." })]).await.unwrap();
    assert_eq!(answer, Value::Null);
    assert_eq!(
        gitlab.sent(),
        [("POST".to_string(), "https://gitlab.com/api/v4/projects/acme%2Fapp/merge_requests/7/notes".to_string(), json!({ "body": "Please remove the FIXME." }))]
    );
}

#[tokio::test]
async fn a_superseded_merge_request_is_closed_with_a_note_saying_why() {
    let gitlab = FakeGitLab::always(200, json!({ "iid": 7, "web_url": "https://gitlab.com/acme/app/-/merge_requests/7", "state": "closed" }));
    let repo = json!({ "slug": "acme/app", "remoteUrl": "git@gitlab.com:acme/app.git" });
    let closed = gitlab.api(GITLAB).call("closeChangeRequest", &[json!({ "repo": repo, "number": 7, "comment": "Superseded." })]).await.unwrap();
    let mr = "https://gitlab.com/api/v4/projects/acme%2Fapp/merge_requests/7".to_string();
    assert_eq!(
        gitlab.sent(),
        [
            ("POST".to_string(), format!("{mr}/notes"), json!({ "body": "Superseded." })),
            ("PUT".to_string(), mr.clone(), json!({ "state_event": "close" })),
            ("GET".to_string(), mr, Value::Null),
        ]
    );
    assert_eq!(closed["state"], "closed");
    assert_eq!(closed["merged"], false);
    assert_eq!(closed["number"], 7);
}

#[tokio::test]
async fn a_change_request_opens_as_a_draft_by_its_title_and_reads_back_its_state() {
    let gitlab = FakeGitLab::new(|path| {
        if path.ends_with("/merge_requests") {
            (201, json!({ "iid": 12, "web_url": "https://gitlab.com/acme/app/-/merge_requests/12", "state": "opened" }))
        } else {
            (200, json!({ "iid": 12, "state": "opened", "title": "Draft: Notes", "merge_status": "can_be_merged", "source_branch": "ws/notes", "sha": "abc", "diff_refs": { "base_sha": "def" } }))
        }
    });
    let api = gitlab.api(GITLAB);
    let repo = json!({ "slug": "acme/app", "remoteUrl": "https://gitlab.com/acme/app.git" });
    let created = api.call("createChangeRequest", &[json!({ "repo": repo, "head": "ws/notes", "base": "main", "title": "Notes", "body": "Why", "draft": true })]).await.unwrap();
    assert_eq!(created, json!({ "number": 12, "url": "https://gitlab.com/acme/app/-/merge_requests/12", "state": "opened", "provider": "gitlab" }));
    assert_eq!(gitlab.sent()[1].2, json!({ "source_branch": "ws/notes", "target_branch": "main", "title": "Draft: Notes", "description": "Why", "remove_source_branch": false }));

    let status = api.call("getChangeRequest", &[repo, json!(12)]).await.unwrap();
    assert_eq!(
        status,
        json!({
            "provider": "gitlab", "number": 12, "url": "", "state": "opened", "merged": false, "draft": true, "mergeable": true,
            "mergeableState": "draft", "headBranch": "ws/notes", "headSha": "abc", "baseSha": "def", "mergeCommitSha": null,
        })
    );
}

fn review_of(approves: bool, comments: &str) -> Value {
    json!({ "repo": { "slug": "acme/app", "remoteUrl": null }, "number": 7, "sha": "abc", "approves": approves, "comments": comments, "key": "k1" })
}

const NOTE: &str = "<!-- autopilot-review:k1 -->";

/// What GitLab is asked to do, without what is only read.
fn posts(gitlab: &FakeGitLab) -> Vec<(String, Value)> {
    let tail = |url: &str| url.rsplit('/').next().unwrap().to_string();
    gitlab.sent().into_iter().filter(|(method, ..)| method == "POST").map(|(_, url, body)| (tail(&url), body)).collect()
}

/// GitLab with this account's approval, its answer to an approval and the notes.
fn reviewing(approved: bool, approving: u16, notes: Value) -> FakeGitLab {
    FakeGitLab::new(move |path| match path.split('?').next().unwrap().rsplit('/').next().unwrap() {
        "approvals" => (200, json!({ "user_has_approved": approved })),
        "approve" => (approving, json!({ "message": "401 Unauthorized" })),
        "notes" => (200, notes.clone()),
        _ => (201, json!({})),
    })
}

#[tokio::test]
async fn a_persons_approval_is_theirs_on_gitlab_at_the_commit_they_read() {
    let gitlab = reviewing(false, 201, json!([]));
    let answer = gitlab.api(GITLAB).call("reviewChangeRequest", &[review_of(true, "")]).await.unwrap();
    assert_eq!(answer, json!({ "postedAs": "review", "existed": false }));
    assert_eq!(posts(&gitlab), [("approve".to_string(), json!({ "sha": "abc" }))]);

    let again = reviewing(true, 201, json!([]));
    let answer = again.api(GITLAB).call("reviewChangeRequest", &[review_of(true, "")]).await.unwrap();
    assert_eq!((answer, posts(&again)), (json!({ "postedAs": "review", "existed": true }), vec![]));

    let moved = reviewing(false, 409, json!([]));
    let error = moved.api(GITLAB).call("reviewChangeRequest", &[review_of(true, "")]).await.unwrap_err();
    assert!(error.message.starts_with("GitLab refused the review of merge request !7"), "{}", error.message);
}

#[tokio::test]
async fn an_author_who_may_not_approve_on_gitlab_leaves_a_note() {
    let gitlab = reviewing(false, 401, json!([]));
    let answer = gitlab.api(GITLAB).call("reviewChangeRequest", &[review_of(true, "Fine.")]).await.unwrap();
    assert_eq!(answer, json!({ "postedAs": "comment", "existed": false }));
    assert_eq!(posts(&gitlab)[1], ("notes".to_string(), json!({ "body": format!("Approved in Autopilot.\n\nFine.\n\n{NOTE}") })));
}

#[tokio::test]
async fn a_request_for_changes_takes_the_approval_back_and_is_one_note_on_gitlab() {
    let gitlab = reviewing(true, 201, json!([{ "body": "Older" }]));
    let answer = gitlab.api(GITLAB).call("reviewChangeRequest", &[review_of(false, "Round it.")]).await.unwrap();
    assert_eq!(answer, json!({ "postedAs": "comment", "existed": false }));
    let note = json!({ "body": format!("Changes requested in Autopilot.\n\nRound it.\n\n{NOTE}") });
    assert_eq!(posts(&gitlab), [("unapprove".to_string(), Value::Null), ("notes".to_string(), note.clone())]);

    let again = reviewing(false, 201, json!([note]));
    let answer = again.api(GITLAB).call("reviewChangeRequest", &[review_of(false, "Round it.")]).await.unwrap();
    assert_eq!((answer, posts(&again)), (json!({ "postedAs": "comment", "existed": true }), vec![]));
}

#[tokio::test]
async fn a_merge_gitlab_refuses_or_leaves_open_fails() {
    let repo = json!({ "slug": "acme/app", "remoteUrl": null });
    let merged = FakeGitLab::always(200, json!({ "state": "merged", "merge_commit_sha": "m1" }));
    let answer = merged.api(GITLAB).call("mergeChangeRequest", &[json!({ "repo": repo, "number": 3, "sha": "h1" })]).await.unwrap();
    assert_eq!(answer, json!({ "merged": true, "sha": "m1", "message": "merged" }));
    assert_eq!(merged.sent()[0].2, json!({ "should_remove_source_branch": false, "sha": "h1" }));

    let open = FakeGitLab::always(200, json!({ "state": "opened" }));
    let error = open.api(GITLAB).call("mergeChangeRequest", &[json!({ "repo": repo, "number": 3 })]).await.unwrap_err();
    assert_eq!(error.message, "GitLab refused to merge merge request !3: HTTP 200");
}

#[tokio::test]
async fn without_a_token_it_is_not_authenticated_and_detect_says_how_to_connect() {
    let gitlab = FakeGitLab::always(200, json!({}));
    let api = GitLab { base: GITLAB.into(), token: None, http: &gitlab, now_ms: 0.0 };
    let error = api.call("getChangeRequest", &[json!({ "slug": "a/b" }), json!(1)]).await.unwrap_err();
    assert_eq!(error.message, "GitLab is not authenticated");
    let status = api.call("detect", &[]).await.unwrap();
    assert_eq!(status["available"], false);
    assert_eq!(status["host"], "gitlab.com");
    assert!(gitlab.sent().is_empty());
    assert_eq!(api.call("gitEnv", &[]).await.unwrap_err().message, "It has no gitEnv");
}

#[test]
fn job_statuses_map_to_the_shared_statuses() {
    assert_eq!(check_status(Some("success")), "passed");
    assert_eq!(check_status(Some("failed")), "failed");
    assert_eq!(check_status(Some("running")), "running");
    assert_eq!(check_status(Some("canceled")), "cancelled");
    assert_eq!(check_status(Some("manual")), "skipped");
    assert_eq!(check_status(Some("created")), "pending");
}

#[test]
fn a_job_keeps_its_stage_and_duration() {
    let check = gitlab_check(&json!({ "id": 804, "name": "mapping", "stage": "integration", "status": "failed", "duration": 160.6, "started_at": "2026-11-18T12:41:02Z" }), 0.0);
    assert_eq!(check["name"], "integration / mapping");
    assert_eq!(check["durationSeconds"].to_string(), "161");
    assert_eq!(check["runId"], "804");
}

const CI: &str = "https://gitlab.test";

#[tokio::test]
async fn the_default_branchs_latest_pipeline_is_read() {
    let gitlab = FakeGitLab::new(|path| {
        if path.contains("/pipelines?ref=main") {
            (200, json!([{ "id": 10, "sha": "aaa" }]))
        } else if path.contains("/pipelines/10/jobs") {
            (200, json!([{ "id": 1, "name": "test", "stage": "ci", "status": "success", "duration": 31 }]))
        } else {
            (500, json!({}))
        }
    });
    let head = gitlab.api(CI).call("ci.head", &[json!("acme/app"), json!("main")]).await.unwrap();
    assert_eq!((head["sha"].clone(), head["status"].clone(), head["checks"][0]["name"].clone()), (json!("aaa"), json!("passed"), json!("ci / test")));
}

#[tokio::test]
async fn a_branch_without_a_pipeline_is_an_empty_scope_not_a_failure() {
    let gitlab = FakeGitLab::always(200, json!([]));
    let head = gitlab.api(CI).call("ci.head", &[json!("acme/app"), json!("main")]).await.unwrap();
    assert_eq!(head, json!({ "branch": "main", "sha": "", "status": "skipped", "checks": [] }));
}

#[tokio::test]
async fn a_branchs_runs_include_its_merge_requests_pipelines_once_newest_first() {
    let gitlab = FakeGitLab::new(|path| {
        if path.contains("/pipelines?ref=feature") {
            (200, json!([{ "id": 20, "iid": 7, "sha": "bbb", "status": "success", "source": "push", "created_at": "2026-11-20T02:00:00Z", "updated_at": "2026-11-20T02:03:00Z" }]))
        } else if path.contains("/merge_requests/4/pipelines") {
            (
                200,
                json!([
                    { "id": 21, "iid": 8, "sha": "ccc", "status": "failed", "source": "merge_request_event", "created_at": "2026-11-20T02:10:00Z", "updated_at": "2026-11-20T02:12:00Z" },
                    { "id": 20, "iid": 7, "sha": "bbb", "status": "success", "source": "push", "created_at": "2026-11-20T02:00:00Z" },
                ]),
            )
        } else {
            (500, json!({}))
        }
    });
    let runs = gitlab.api(CI).call("ci.runs", &[json!("acme/app"), json!("feature"), json!(4)]).await.unwrap();
    let rows: Vec<Value> = runs.as_array().unwrap().iter().map(|r| json!([r["id"], r["number"], r["status"], r["conclusion"], r["trigger"], r["durationSeconds"]])).collect();
    assert_eq!(rows, [json!(["21", 8, "failed", "failed", "change", 120]), json!(["20", 7, "passed", null, "branch", 180])]);
}

#[tokio::test]
async fn a_commits_pipelines_are_looked_up_by_commit_whichever_ref_ran_them() {
    let gitlab = FakeGitLab::new(|path| {
        if path.ends_with("/projects/acme%2Fapp/pipelines?sha=ccc&per_page=100&page=1") {
            (200, json!([{ "id": 31, "iid": 9, "sha": "ccc", "status": "running", "source": "merge_request_event", "created_at": "2026-11-20T03:00:00Z" }]))
        } else {
            (500, json!({}))
        }
    });
    let runs = gitlab.api(CI).call("ci.commitRuns", &[json!("acme/app"), json!("ccc")]).await.unwrap();
    let rows: Vec<Value> = runs.as_array().unwrap().iter().map(|r| json!([r["id"], r["sha"], r["status"], r["trigger"]])).collect();
    assert_eq!(rows, [json!(["31", "ccc", "running", "change"])]);
    assert_eq!(gitlab.sent().len(), 1);
}

#[tokio::test]
async fn a_pipelines_jobs_carry_their_traces_and_an_erased_or_refused_one_says_why() {
    let gitlab = FakeGitLab::new(|path| {
        if path.ends_with("/pipelines/21") {
            (200, json!({ "id": 21, "iid": 8, "sha": "ccc", "status": "failed", "source": "push", "duration": 120 }))
        } else if path.contains("/pipelines/21/jobs") {
            (
                200,
                json!([
                    { "id": 1, "name": "build", "stage": "build", "status": "success" },
                    { "id": 2, "name": "test", "stage": "test", "status": "failed" },
                    { "id": 3, "name": "old", "stage": "test", "status": "success", "erased_at": "2026-11-01T00:00:00Z" },
                ]),
            )
        } else if path.ends_with("/jobs/1/trace") {
            (200, json!("$ make"))
        } else if path.ends_with("/jobs/2/trace") {
            (403, json!({}))
        } else {
            (500, json!({}))
        }
    });
    let detail = gitlab.api(CI).call("ci.run", &[json!("acme/app"), json!("21")]).await.unwrap();
    assert_eq!(detail["run"]["durationSeconds"], 120);
    let rows: Vec<Value> = detail["jobs"].as_array().unwrap().iter().map(|j| json!([j["name"], j["status"], j["logState"], j["log"]])).collect();
    assert_eq!(
        rows,
        [json!(["build / build", "passed", "ok", "$ make"]), json!(["test / test", "failed", "denied", null]), json!(["test / old", "passed", "expired", null])]
    );
}

#[tokio::test]
async fn a_missing_token_is_named_as_no_connection() {
    let gitlab = FakeGitLab::always(200, json!([]));
    let api = GitLab { base: CI.into(), token: None, http: &gitlab, now_ms: 0.0 };
    let error = api.call("ci.runs", &[json!("a/b"), json!("main"), Value::Null]).await.unwrap_err();
    assert_eq!((error.name.as_deref(), error.state.as_deref()), (Some("CiError"), Some("no_connection")));
}

#[tokio::test]
async fn a_merge_request_already_open_on_the_branch_is_adopted_not_duplicated() {
    let gitlab = FakeGitLab::new(|path| {
        if path.contains("source_branch=ws%2Fnotes") {
            (200, json!([{ "iid": 4, "web_url": "https://gitlab.com/acme/app/-/merge_requests/4", "state": "opened" }]))
        } else {
            (201, json!({ "iid": 5, "web_url": "https://gitlab.com/acme/app/-/merge_requests/5", "state": "opened" }))
        }
    });
    let repo = json!({ "slug": "acme/app", "remoteUrl": "https://gitlab.com/acme/app.git" });
    let adopted = gitlab.api(GITLAB).call("createChangeRequest", &[json!({ "repo": repo, "head": "ws/notes", "base": "main", "title": "Notes" })]).await.unwrap();
    assert_eq!(adopted, json!({ "number": 4, "url": "https://gitlab.com/acme/app/-/merge_requests/4", "state": "opened", "provider": "gitlab" }));
    assert_eq!(gitlab.sent().len(), 1, "nothing was created");
}
