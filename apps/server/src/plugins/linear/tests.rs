use std::sync::Mutex;

use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use super::client::{Graphql, LinearClient, State};
use super::tools::{call, operation_types};
use super::*;

/// Linear answering each request by its body, recording what was sent.
struct FakeLinear {
    answer: Box<dyn Fn(&Value) -> Value + Send + Sync>,
    sent: Mutex<Vec<(String, Value)>>,
}

impl FakeLinear {
    fn new(answer: impl Fn(&Value) -> Value + Send + Sync + 'static) -> FakeLinear {
        FakeLinear { answer: Box::new(answer), sent: Mutex::new(Vec::new()) }
    }

    fn sent(&self) -> Vec<(String, Value)> {
        self.sent.lock().unwrap().clone()
    }
}

impl Graphql for FakeLinear {
    fn post<'a>(&'a self, api_key: &'a str, body: Value) -> BoxFuture<'a, Result<(u16, Value), String>> {
        self.sent.lock().unwrap().push((api_key.to_string(), body.clone()));
        let data = (self.answer)(&body);
        Box::pin(async move { Ok((200, json!({ "data": data }))) })
    }
}

fn state(id: &str, name: &str, kind: &str) -> State {
    State { id: id.into(), name: name.into(), kind: kind.into() }
}

fn config(value: Value) -> LinearConfig {
    parse_config(&value, None)
}

#[test]
fn state_types_map_to_the_board_without_relying_on_editable_names() {
    let plain = config(json!({}));
    let status = |name: &str, kind: &str| status_for_state(Some(&state("s", name, kind)), &plain);
    assert_eq!(status("Icebox", "backlog"), "backlog");
    assert_eq!(status("Todo", "unstarted"), "planned");
    assert_eq!(status("Doing", "started"), "in_progress");
    assert_eq!(status("Code Review", "started"), "in_review");
    assert_eq!(status("Shipped", "completed"), "done");
    assert_eq!(status_for_state(None, &plain), "backlog");
}

#[test]
fn an_explicit_state_map_overrides_the_heuristic_in_both_directions() {
    let states = [state("s_backlog", "Backlog", "backlog"), state("s_started", "Doing", "started")];
    let mapped = config(json!({ "statusMap": { "s_started": "in_review" }, "stateMap": { "backlog": "s_started" } }));
    assert_eq!(status_for_state(Some(&states[1]), &mapped), "in_review");
    assert_eq!(state_for_status("backlog", &states, &mapped).map(|state| state.id.as_str()), Some("s_started"));
}

#[test]
fn cancelled_maps_to_the_cancellation_state_instead_of_done() {
    let cancelled = [state("cancel", "Canceled", "canceled")];
    let plain = config(json!({}));
    assert_eq!(status_for_state(Some(&cancelled[0]), &plain), "cancelled");
    assert_eq!(state_for_status("cancelled", &cancelled, &plain).map(|state| state.id.as_str()), Some("cancel"));
    assert!(state_for_status("done", &cancelled, &plain).is_none());
    assert_eq!(config(json!({ "stateMap": { "cancelled": "cancel", "nonsense": "x" } })).state_map.len(), 1);
}

#[test]
fn the_config_defaults_and_keeps_its_key_out_of_the_public_view() {
    let parsed = parse_config(&json!(r#"{"teamKey":" ENG ","conflictPolicy":"remote","autoStart":false}"#), Some("lin_env"));
    assert_eq!(parsed.api_key, "lin_env", "the environment's key stands in");
    assert_eq!(parsed.team_key.as_deref(), Some("ENG"));
    assert!(parsed.import_issues && parsed.export_tasks && !parsed.auto_start);
    assert_eq!(parsed.conflict_policy, "remote");
    assert!(parsed.configured());
    let public = parsed.public();
    assert_eq!(public["hasApiKey"], true);
    assert!(public.get("apiKey").is_none());
    assert!(!config(json!({ "apiKey": "k" })).configured(), "a team is needed too");
}

#[test]
fn uploads_are_fetched_with_the_api_key_and_nothing_else_is() {
    let request = image_request("https://uploads.linear.app/org/file/shot.png", "lin_api_x").unwrap();
    assert_eq!(request.url, "https://uploads.linear.app/org/file/shot.png");
    assert_eq!(request.headers, [("authorization".to_string(), "lin_api_x".to_string())]);
    assert!(image_request("https://example.com/shot.png", "lin_api_x").is_none());
    assert!(image_request("http://uploads.linear.app/shot.png", "lin_api_x").is_none());
}

#[test]
fn a_ticket_is_named_by_its_identifier() {
    let ticket = ticket(&json!({ "external_source": "linear", "external_identifier": " ENG-7 ", "external_url": "" }));
    assert_eq!(ticket, json!({ "provider": "linear", "reference": "ENG-7", "key": "ENG-7", "url": null, "repository": null, "closes": "Fixes ENG-7", "partOf": "Refs ENG-7" }));
    assert_eq!(super::ticket(&json!({ "external_source": "github", "external_identifier": "#3" })), Value::Null);
}

/// A team of `total` issues, paged by Linear's cursor, counting the page sizes asked for.
fn paged(total: usize) -> FakeLinear {
    FakeLinear::new(move |body| {
        let variables = &body["variables"];
        let first = variables["first"].as_u64().unwrap() as usize;
        let start = variables["after"].as_str().map_or(0, |after| after.parse().unwrap());
        let end = (start + first).min(total);
        let nodes: Vec<Value> = (start..end).map(|index| json!({ "id": format!("issue_{}", index + 1), "identifier": format!("ENG-{}", index + 1), "number": index + 1 })).collect();
        let more = end < total;
        json!({ "issues": { "nodes": nodes, "pageInfo": { "hasNextPage": more, "endCursor": if more { json!(end.to_string()) } else { Value::Null } } } })
    })
}

#[tokio::test]
async fn issue_paging_reads_every_page_instead_of_stopping_at_500() {
    let linear = paged(617);
    let client = LinearClient { api_key: "lin_api_test".into(), graphql: &linear };
    let issues = client.issues("team_uuid", None).await.unwrap();
    assert_eq!(issues.len(), 617);
    assert_eq!(issues[616].identifier, "ENG-617");
    let sizes: Vec<u64> = linear.sent().iter().map(|(_, body)| body["variables"]["first"].as_u64().unwrap()).collect();
    assert_eq!(sizes.len(), 7, "each page once");
    assert!(sizes.iter().all(|size| *size <= 100));
}

#[tokio::test]
async fn an_explicit_issue_cap_still_limits_the_pages_read() {
    let linear = paged(350);
    let client = LinearClient { api_key: "lin_api_test".into(), graphql: &linear };
    assert_eq!(client.issues("team_uuid", Some(150)).await.unwrap().len(), 150);
    assert_eq!(linear.sent().len(), 2);
}

#[test]
fn only_top_level_operations_count_as_mutations() {
    assert_eq!(operation_types("{ issue(id: \"mutation\") { title } }"), ["query"]);
    assert_eq!(operation_types("query Q { mutation: issue(id: \"a\") { title } }"), ["query"]);
    let mut both = operation_types("query A { a } \"\"\"doc\"\"\" mutation B { b }");
    both.sort_unstable();
    assert_eq!(both, ["mutation", "query"]);
    assert_eq!(operation_types("fragment F on Issue { id } subscription S { s }"), ["subscription"]);
}

fn fake_api() -> FakeLinear {
    FakeLinear::new(|body| {
        let query = body["query"].as_str().unwrap_or_default();
        if query.contains("CommentIssue") {
            if body["variables"]["id"] == "ENG-404" {
                json!({ "issue": null })
            } else {
                json!({ "issue": { "id": "uuid-12", "identifier": "ENG-12" } })
            }
        } else if query.contains("commentCreate") {
            json!({ "commentCreate": { "success": true, "comment": { "id": "c1", "url": "https://linear.app/c1" } } })
        } else {
            json!({ "viewer": { "id": "u1" } })
        }
    })
}

#[tokio::test]
async fn the_tools_pass_the_projects_own_key_through_and_keep_read_separate_from_write() {
    let api = fake_api();
    let connected = config(json!({ "apiKey": "lin_api_secret", "teamId": "team_1" }));
    let linked = Some(&connected);

    assert_eq!(call("read", &json!({ "query": "{ viewer { id } }" }), linked, &api).await.unwrap(), json!({ "data": { "viewer": { "id": "u1" } } }));
    assert_eq!(api.sent()[0].0, "lin_api_secret");

    let refused = call("read", &json!({ "query": "# a comment\nmutation Up { issueUpdate(id: \"x\", input: {}) { success } }" }), linked, &api).await.unwrap();
    assert_eq!(refused["state"], "refused");
    assert_eq!(api.sent().len(), 1, "a refused mutation never reaches Linear");

    let commented = call("comment", &json!({ "issue": "ENG-12", "body": "Looked into it." }), linked, &api).await.unwrap();
    assert_eq!(commented, json!({ "issue": "ENG-12", "comment": { "id": "c1", "url": "https://linear.app/c1" } }));
    assert_eq!(api.sent().last().unwrap().1["variables"], json!({ "input": { "issueId": "uuid-12", "body": "Looked into it." } }));
    assert_eq!(call("comment", &json!({ "issue": "ENG-404", "body": "x" }), linked, &api).await.unwrap()["state"], "not_found");

    call("write", &json!({ "query": "mutation { issueUpdate(id: \"x\", input: {}) { success } }" }), linked, &api).await.unwrap();
    assert!(api.sent().last().unwrap().1["query"].as_str().unwrap().contains("issueUpdate"));

    assert_eq!(call("read", &json!({ "query": "{ viewer { id } }" }), None, &api).await.unwrap()["state"], "no_connection");
    assert_eq!(call("read", &json!({ "query": "{ a }", "variables": "[1]" }), linked, &api).await.unwrap()["error"], "variables must be a JSON object.");
}

#[test]
fn the_tools_are_granted_by_role() {
    let roles: Vec<(&str, Vec<&str>)> = tools::declared().iter().map(|tool| (tool.id, tool.roles.to_vec())).collect();
    assert_eq!(
        roles,
        [("read", vec!["engineering", "pm", "breakout"]), ("comment", vec!["engineering", "pm", "breakout"]), ("write", vec!["pm", "breakout"])]
    );
    assert!(tools::declared().iter().all(|tool| tool.checks_availability), "a project without a connection is not offered them");
}
