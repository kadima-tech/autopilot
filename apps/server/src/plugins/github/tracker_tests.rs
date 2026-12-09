//! The GitHub tracker's pure parts (`github.test.ts`): the state mapping,
//! the issue a card carries, its branch and change-request ticket, the view
//! and auth a connection publishes, and how an issue's images are fetched.
//! The sync and the claim against a database are in `tests/github.rs`.

use autopilot_contracts::views::ProjectIntegrationAuthState;
use serde_json::{json, Map, Value};

use super::account::{parse_config, Env};
use super::sync::{state_for_status, status_for_issue};
use super::tracker::{auth_changes_at, image_request, issue_branch, issue_for_task, map_auth, ticket, work_link, IssueRef};
use crate::plugins::native::NativeTracker;

#[test]
fn github_open_and_closed_states_map_to_the_board_without_inventing_workflow_states() {
    assert_eq!(status_for_issue(false, None), "planned");
    assert_eq!(status_for_issue(true, Some("completed")), "done");
    assert_eq!(status_for_issue(true, Some("not_planned")), "cancelled");
    assert_eq!(state_for_status("done"), ("closed", Some("completed")));
    assert_eq!(state_for_status("cancelled"), ("closed", Some("not_planned")));
    assert_eq!(state_for_status("in_progress"), ("open", None));
}

#[test]
fn a_github_task_branch_carries_the_issue_number() {
    let issue = IssueRef { owner: "acme".into(), repo: "web".into(), number: 42 };
    assert_eq!(issue_branch("Ship onboarding", "ws_abcde", &issue), "agent/gh-42-ship-onboarding-abcde");
}

#[test]
fn the_issue_a_card_carries_comes_from_its_metadata_or_its_identifier() {
    let from_metadata = json!({ "external_metadata": { "repository": { "owner": "acme", "repo": "web" } }, "external_number": 7 });
    assert_eq!(issue_for_task(&from_metadata), Some(IssueRef { owner: "acme".into(), repo: "web".into(), number: 7 }));
    let from_identifier = json!({ "external_identifier": " acme/api#12 " });
    assert_eq!(issue_for_task(&from_identifier), Some(IssueRef { owner: "acme".into(), repo: "api".into(), number: 12 }));
    assert_eq!(issue_for_task(&json!({ "external_identifier": "ENG-12" })), None);
}

#[test]
fn a_change_request_names_the_issue_short_in_its_own_repository_and_qualified_elsewhere() {
    let task = json!({ "external_source": "github", "external_identifier": "acme/web#42", "external_url": " https://github.com/acme/web/issues/42 " });
    let own = ticket(&task, &json!("acme/web"));
    assert_eq!(own, json!({ "provider": "github", "reference": "#42", "key": "#42", "url": "https://github.com/acme/web/issues/42", "repository": "acme/web", "closes": "Closes #42", "partOf": "Part of #42" }));
    assert_eq!(ticket(&task, &json!("acme/api"))["closes"], "Closes acme/web#42");
    assert_eq!(ticket(&json!({ "external_source": "linear", "external_identifier": "acme/web#42" }), &Value::Null), Value::Null);
    assert_eq!(work_link(&task, "Ship onboarding", "ws_abcde"), json!({ "branch": "agent/gh-42-ship-onboarding-abcde", "externalId": "acme/web#42" }));
    assert_eq!(work_link(&json!({}), "x", "ws_abcde"), Value::Null);
}

#[test]
fn the_view_hides_the_credential_and_says_whether_the_connection_is_configured() {
    let tracker = super::tracker::GitHubTracker;
    let (view, configured) = tracker.view(&json!({ "repository": "acme/web", "token": "gho_secret", "tokenSource": "oauth", "oauthLogin": "octocat", "oauthScopes": ["repo"], "oauthConnectedAt": "2026-01-01T00:00:00.000Z" })).unwrap();
    assert!(configured);
    assert_eq!(view["hasToken"], true);
    assert_eq!(view["tokenSource"], "oauth");
    assert_eq!(view["oauthLogin"], "octocat");
    assert_eq!(view["repository"], "acme/web");
    assert!(!view.to_string().contains("gho_secret"));
    let (view, configured) = tracker.view(&json!({ "repository": "acme/web" })).unwrap();
    assert!(!configured || std::env::var("GITHUB_TOKEN").is_ok_and(|token| !token.is_empty()));
    assert_eq!(view["repository"], "acme/web");
    assert!(tracker.view(&json!({ "repository": "not-a-repo" })).unwrap_err().contains("owner/name"));
}

fn status(pairs: &[(&str, &str)]) -> Map<String, Value> {
    pairs.iter().map(|(key, value)| (key.to_string(), json!(value))).collect()
}

#[test]
fn the_auth_reads_the_token_its_expiry_and_the_stored_reconnect_marker() {
    let config = |raw: Value| parse_config(&raw, &Env::default()).unwrap();
    let now = autopilot_contracts::js::parse_date_ms("2026-01-01T12:00:00.000Z").unwrap();
    assert_eq!(map_auth(&config(json!({ "repository": "a/b" })), &Map::new(), now).state, ProjectIntegrationAuthState::Disconnected);
    let live = config(json!({ "token": "t", "repository": "a/b" }));
    assert_eq!(map_auth(&live, &Map::new(), now).state, ProjectIntegrationAuthState::Connected);
    let marked = map_auth(&live, &status(&[("auth", "needs_reauth"), ("authMessage", "Revoked")]), now);
    assert_eq!((marked.state, marked.message.as_deref()), (ProjectIntegrationAuthState::NeedsReauth, Some("Revoked")));
    let legacy = map_auth(&live, &status(&[("state", "error"), ("message", "Bad credentials")]), now);
    assert_eq!(legacy.state, ProjectIntegrationAuthState::NeedsReauth);

    let expired = config(json!({ "token": "t", "oauthExpiresAt": "2026-01-01T11:00:00.000Z" }));
    let auth = map_auth(&expired, &Map::new(), now);
    assert_eq!(auth.state, ProjectIntegrationAuthState::NeedsReauth);
    assert!(auth.message.unwrap().contains("authorization has expired"));
    let renewable = config(json!({ "token": "t", "oauthExpiresAt": "2026-01-01T11:00:00.000Z", "oauthRefreshToken": "r" }));
    assert_eq!(map_auth(&renewable, &Map::new(), now).state, ProjectIntegrationAuthState::Connected, "a refresh token renews it before the next request");

    // When the auth changes with nothing written: the expiry less the skew, or the refresh token's own expiry.
    assert_eq!(auth_changes_at(&expired), Some(autopilot_contracts::js::parse_date_ms("2026-01-01T10:59:00.000Z").unwrap()));
    assert_eq!(auth_changes_at(&renewable), None, "a refresh token without an expiry renews forever");
    let bounded = config(json!({ "token": "t", "oauthExpiresAt": "2026-01-01T11:00:00.000Z", "oauthRefreshToken": "r", "oauthRefreshTokenExpiresAt": "2026-06-01T00:00:00.000Z" }));
    assert_eq!(auth_changes_at(&bounded), autopilot_contracts::js::parse_date_ms("2026-06-01T00:00:00.000Z"));
    assert_eq!(auth_changes_at(&config(json!({ "token": "t" }))), None);
}

#[test]
fn an_issues_images_are_requested_through_github_with_the_token_and_only_from_github() {
    let api = "https://api.github.com";
    let request = image_request("https://github.com/acme/web/blob/abc123/screenshots/2026-11-16/shot.png?raw=true", "ghp_test", api).unwrap();
    assert_eq!(request.url, "https://api.github.com/repos/acme/web/contents/screenshots/2026-11-16/shot.png?ref=abc123");
    let headers: Vec<(&str, &str)> = request.headers.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
    assert_eq!(headers, [("authorization", "Bearer ghp_test"), ("accept", "application/vnd.github.raw"), ("x-github-api-version", "2022-11-28")]);
    assert_eq!(image_request("https://raw.githubusercontent.com/acme/web/main/docs/a.png", "ghp_test", api).unwrap().url, "https://api.github.com/repos/acme/web/contents/docs/a.png?ref=main");
    let upload = image_request("https://github.com/user-attachments/assets/1234", "ghp_test", api).unwrap();
    assert_eq!((upload.url.as_str(), upload.headers.clone()), ("https://github.com/user-attachments/assets/1234", vec![("authorization".to_string(), "Bearer ghp_test".to_string())]));
    assert!(image_request("https://private-user-images.githubusercontent.com/1/a.png?jwt=x", "ghp_test", api).unwrap().headers.is_empty());
    assert!(image_request("https://evil.example/github.com/acme/web/blob/a/b.png", "ghp_test", api).is_none());
    assert!(image_request("https://github.com/acme/web/issues/1", "ghp_test", api).is_none());
    // GitHub Enterprise: the web host goes with its API base.
    assert_eq!(image_request("https://ghe.acme.dev/acme/web/blob/abc/a.png?raw=true", "t", "https://ghe.acme.dev/api/v3").unwrap().url, "https://ghe.acme.dev/api/v3/repos/acme/web/contents/a.png?ref=abc");
}
