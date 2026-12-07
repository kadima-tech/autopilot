//! The Linear sync and claim (`plugins/linear/sync.rs`) against a real
//! database and an in-memory Linear: imports, pulls that never start work,
//! local edits pushed back, claims, a card moved mid-sync keeping its move,
//! and local cards exported.

mod support;

use std::sync::{Arc, Mutex};

use autopilot_server::plugins::linear::{claim, sync_integration, Graphql};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::Database;

fn issue_node(id: usize, title: &str) -> Value {
    json!({
        "id": format!("issue_{id}"),
        "identifier": format!("ENG-{id}"),
        "number": id,
        "title": title,
        "description": "Make the first run obvious.",
        "url": format!("https://linear.app/acme/issue/ENG-{id}"),
        "updatedAt": "2026-01-01T10:00:00.000Z",
        "priority": 1,
        "state": { "id": "state_todo", "name": "Todo", "type": "unstarted" },
        "assignee": null,
        "team": { "id": "team_1", "key": "ENG", "name": "Engineering" },
    })
}

#[derive(Default)]
struct Remote {
    issues: Vec<Value>,
    updates: Vec<(String, Value)>,
    creates: Vec<Value>,
}

/// An issue whose update is held, and who to tell when it is reached.
type UpdateHook = Arc<Mutex<Option<(String, tokio::sync::oneshot::Sender<()>)>>>;

/// A tiny Linear: a team's states and issues, honouring the cursor, updates and creates.
#[derive(Clone)]
struct FakeLinear {
    remote: Arc<Mutex<Remote>>,
    /// Runs before an update of this issue is answered: the board changing mid-sync.
    before_update: UpdateHook,
}

fn states() -> Value {
    json!([
        { "id": "state_backlog", "name": "Backlog", "type": "backlog" },
        { "id": "state_todo", "name": "Todo", "type": "unstarted" },
        { "id": "state_started", "name": "In Progress", "type": "started" },
        { "id": "state_review", "name": "In Review", "type": "started" },
        { "id": "state_done", "name": "Done", "type": "completed" },
    ])
}

fn user(id: &str) -> Value {
    match id {
        "user_me" => json!({ "id": "user_me", "name": "Autopilot", "email": "bot@example.test" }),
        "user_other" => json!({ "id": "user_other", "name": "Someone Else", "email": "other@example.test" }),
        _ => Value::Null,
    }
}

impl FakeLinear {
    fn new(issues: Vec<Value>) -> FakeLinear {
        FakeLinear { remote: Arc::new(Mutex::new(Remote { issues, ..Remote::default() })), before_update: Arc::default() }
    }

    fn issue(&self, index: usize) -> Value {
        self.remote.lock().unwrap().issues[index].clone()
    }

    fn edit(&self, index: usize, change: impl FnOnce(&mut Value)) {
        change(&mut self.remote.lock().unwrap().issues[index]);
    }

    fn answer(&self, body: &Value) -> Value {
        let query = body["query"].as_str().unwrap_or_default();
        let variables = &body["variables"];
        let mut remote = self.remote.lock().unwrap();
        if query.contains("TeamStates") {
            return json!({ "team": { "id": "team_1", "states": { "nodes": states() } } });
        }
        if query.contains("TeamIssues") {
            let first = variables["first"].as_u64().unwrap() as usize;
            let start = variables["after"].as_str().map_or(0, |after| after.parse().unwrap());
            let end = (start + first).min(remote.issues.len());
            let more = end < remote.issues.len();
            return json!({ "issues": { "nodes": remote.issues[start..end], "pageInfo": { "hasNextPage": more, "endCursor": if more { json!(end.to_string()) } else { Value::Null } } } });
        }
        if query.contains("Viewer") {
            return json!({ "viewer": user("user_me") });
        }
        if query.contains("query User") {
            return json!({ "user": user(variables["id"].as_str().unwrap_or_default()) });
        }
        if query.contains("IssueUpdate") {
            let (id, input) = (variables["id"].as_str().unwrap().to_string(), variables["input"].clone());
            remote.updates.push((id.clone(), input.clone()));
            let Some(issue) = remote.issues.iter_mut().find(|issue| issue["id"] == id) else {
                return json!({ "issueUpdate": { "success": false, "issue": null } });
            };
            if let Some(title) = input.get("title").filter(|title| title.is_string()) {
                issue["title"] = title.clone();
            }
            if let Some(description) = input.get("description") {
                issue["description"] = description.clone();
            }
            if let Some(state) = input["stateId"].as_str() {
                if let Some(found) = states().as_array().unwrap().iter().find(|known| known["id"] == state) {
                    issue["state"] = found.clone();
                }
            }
            match input.get("assigneeId") {
                Some(Value::Null) => issue["assignee"] = Value::Null,
                Some(Value::String(id)) => issue["assignee"] = user(id),
                _ => {}
            }
            issue["updatedAt"] = json!("2026-01-02T10:00:00.000Z");
            return json!({ "issueUpdate": { "success": true, "issue": issue } });
        }
        if query.contains("IssueCreate") {
            let input = variables["input"].clone();
            remote.creates.push(input.clone());
            let index = remote.issues.len() + 1;
            let mut created = issue_node(index, input["title"].as_str().unwrap_or_default());
            created["description"] = input.get("description").cloned().unwrap_or(Value::Null);
            created["state"] = states().as_array().unwrap().iter().find(|state| state["id"] == input["stateId"]).cloned().unwrap_or_else(|| states()[0].clone());
            remote.issues.push(created.clone());
            return json!({ "issueCreate": { "success": true, "issue": created } });
        }
        panic!("Unexpected Linear query: {query}");
    }
}

impl Graphql for FakeLinear {
    fn post<'a>(&'a self, api_key: &'a str, body: Value) -> BoxFuture<'a, Result<(u16, Value), String>> {
        assert_eq!(api_key, "lin_api_test");
        Box::pin(async move {
            let hook = {
                let mut hook = self.before_update.lock().unwrap();
                let fires = hook.as_ref().is_some_and(|(issue, _)| body["query"].as_str().unwrap_or_default().contains("IssueUpdate") && body["variables"]["id"] == issue.as_str());
                if fires {
                    hook.take()
                } else {
                    None
                }
            };
            if let Some((_, fired)) = hook {
                let _ = fired.send(());
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
            Ok((200, json!({ "data": self.answer(&body) })))
        })
    }
}

async fn seeded() -> Option<(Database, PgPool)> {
    let database = Database::open().await?;
    let db = database.pool().await;
    autopilot_server::db::apply_schema(&db).await.unwrap();
    for statement in [
        "insert into projects (id, name, slug) values ('proj_1', 'Checkout', 'checkout')",
        r#"insert into project_integrations (id, project_id, provider, name, config) values ('int_1', 'proj_1', 'linear', 'Linear', '{"apiKey":"lin_api_test","teamId":"team_1"}')"#,
    ] {
        sqlx::query(statement).execute(&db).await.unwrap();
    }
    Some((database, db))
}

async fn task(db: &PgPool, sql: &str) -> Value {
    let row = sqlx::query(sql).fetch_one(db).await.unwrap();
    Value::Object(autopilot_server::db::node_row(&row))
}

async fn sync(db: &PgPool, linear: &FakeLinear) -> Value {
    sync_integration(db, linear, "int_1", None, None).await.unwrap()
}

async fn close(database: Database, db: PgPool) {
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issue_moved_to_started_in_linear_updates_the_card_but_never_starts_an_agent() {
    let Some((database, db)) = seeded().await else { return };
    let linear = FakeLinear::new(vec![issue_node(1, "Ship onboarding")]);
    let first = sync(&db, &linear).await;
    assert_eq!(first["imported"], 1);
    let card = task(&db, "select * from project_tasks where external_id = 'issue_1'").await;
    assert_eq!((card["status"].as_str(), card["external_identifier"].as_str(), card["external_number"].as_i64()), (Some("planned"), Some("ENG-1"), Some(1)));

    linear.edit(0, |issue| {
        issue["state"] = json!({ "id": "state_started", "name": "In Progress", "type": "started" });
        issue["assignee"] = user("user_other");
        issue["title"] = json!("Ship onboarding v2");
        issue["updatedAt"] = json!("2026-01-03T10:00:00.000Z");
    });
    assert_eq!(sync(&db, &linear).await["updatedFromRemote"], 1);
    let card = task(&db, "select * from project_tasks where external_id = 'issue_1'").await;
    assert_eq!(card["status"], "in_progress");
    assert_eq!(card["title"], "Ship onboarding v2");
    assert_eq!((card["assignee_id"].as_str(), card["assignee_name"].as_str()), (Some("user_other"), Some("Someone Else")));
    let workstreams: i64 = sqlx::query_scalar("select count(*) from workstreams").fetch_one(&db).await.unwrap();
    assert_eq!(workstreams, 0, "external status changes must not start work");

    let integration = task(&db, "select status, published from project_integrations where id = 'int_1'").await;
    assert_eq!(integration["status"]["state"], "ok");
    assert_eq!(integration["published"]["configured"], true, "the native tracker published the connection's view");
    assert_eq!(integration["published"]["config"]["hasApiKey"], true);
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_imports_a_team_with_more_than_500_issues() {
    let Some((database, db)) = seeded().await else { return };
    let linear = FakeLinear::new((1..=503).map(|index| issue_node(index, &format!("Issue {index}"))).collect());
    assert_eq!(sync(&db, &linear).await["imported"], 503);
    let count: i64 = sqlx::query_scalar("select count(*) from project_tasks where external_source = 'linear'").fetch_one(&db).await.unwrap();
    assert_eq!(count, 503);
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_edit_is_pushed_back_instead_of_overwritten_by_the_next_pull() {
    let Some((database, db)) = seeded().await else { return };
    let linear = FakeLinear::new(vec![issue_node(1, "Ship onboarding")]);
    sync(&db, &linear).await;
    sqlx::query("update project_tasks set title = 'Renamed on our board', status = 'in_progress', updated_at = now() where external_id = 'issue_1'").execute(&db).await.unwrap();
    assert_eq!(sync(&db, &linear).await["pushedToRemote"], 1);
    assert_eq!(linear.issue(0)["title"], "Renamed on our board");
    assert_eq!(linear.issue(0)["state"]["id"], "state_started");
    assert_eq!(linear.remote.lock().unwrap().updates.len(), 1);
    let card = task(&db, "select * from project_tasks where external_id = 'issue_1'").await;
    assert_eq!((card["title"].as_str(), card["status"].as_str()), (Some("Renamed on our board"), Some("in_progress")));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claim_assigns_the_connected_user_and_a_claimed_move_is_pushed_not_pulled_back() {
    let Some((database, db)) = seeded().await else { return };
    let linear = FakeLinear::new(vec![issue_node(1, "Ship onboarding")]);
    sync(&db, &linear).await;
    let id = task(&db, "select id from project_tasks where external_id = 'issue_1'").await["id"].as_str().unwrap().to_string();

    // The board drop: the card moves, then the start path claims the ticket.
    sqlx::query("update project_tasks set status = 'in_progress', updated_at = now() where id = $1").bind(&id).execute(&db).await.unwrap();
    let claimed = claim(&db, &linear, &id, None).await.unwrap();
    assert_eq!((claimed["ok"].as_bool(), claimed["claimed"].as_bool(), claimed["assignee"]["id"].as_str()), (Some(true), Some(true), Some("user_me")));
    assert_eq!(linear.issue(0)["assignee"]["id"], "user_me");
    let card = task(&db, &format!("select * from project_tasks where id = '{id}'")).await;
    assert_eq!((card["assignee_id"].as_str(), card["assignee_name"].as_str()), (Some("user_me"), Some("Autopilot")));

    // Someone edits the ticket in Linear before the next sync.
    linear.edit(0, |issue| {
        issue["description"] = json!("Edited in Linear.");
        issue["updatedAt"] = json!("2026-01-04T10:00:00.000Z");
    });
    sync(&db, &linear).await;
    assert_eq!(task(&db, &format!("select status from project_tasks where id = '{id}'")).await["status"], "in_progress", "the move sticks");
    assert_eq!(linear.issue(0)["state"]["id"], "state_started", "and reaches Linear");

    let local = claim(&db, &linear, "ptask_missing", None).await.unwrap();
    assert_eq!((local["ok"].as_bool(), local["required"].as_bool()), (Some(false), Some(false)));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_moved_while_a_sync_is_talking_to_linear_keeps_its_move() {
    let Some((database, db)) = seeded().await else { return };
    let linear = FakeLinear::new(vec![issue_node(1, "Ship onboarding"), issue_node(2, "Second")]);
    sync(&db, &linear).await;
    let second = task(&db, "select id from project_tasks where external_id = 'issue_2'").await["id"].as_str().unwrap().to_string();

    // The next pass pushes ENG-1 (renamed here) and pulls ENG-2 (renamed in
    // Linear). While ENG-1's push is in flight the user drags ENG-2's card.
    sqlx::query("update project_tasks set title = 'Renamed here', updated_at = now() where external_id = 'issue_1'").execute(&db).await.unwrap();
    linear.edit(1, |issue| {
        issue["title"] = json!("Renamed in Linear");
        issue["updatedAt"] = json!("2026-01-04T10:00:00.000Z");
    });
    let (fired, pushing) = tokio::sync::oneshot::channel();
    *linear.before_update.lock().unwrap() = Some(("issue_1".into(), fired));
    let drag = {
        let (db, second) = (db.clone(), second.clone());
        tokio::spawn(async move {
            pushing.await.unwrap();
            sqlx::query("update project_tasks set status = 'in_review', updated_at = now() where id = $1").bind(&second).execute(&db).await.unwrap();
        })
    };
    sync(&db, &linear).await;
    drag.await.unwrap();
    let status = async || task(&db, &format!("select status from project_tasks where id = '{second}'")).await["status"].clone();
    assert_eq!(status().await, "in_review", "the pull did not overwrite the drag");
    sync(&db, &linear).await;
    assert_eq!(status().await, "in_review", "nor did the next pass");
    assert_eq!(linear.issue(1)["state"]["id"], "state_review");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_cards_without_a_ticket_are_exported_when_the_connection_allows_it() {
    let Some((database, db)) = seeded().await else { return };
    sqlx::query("insert into project_tasks (id, project_id, title, objective, status, sort_order) values ('ptask_local', 'proj_1', 'Write the migration', 'Add the column.', 'planned', 0)")
        .execute(&db)
        .await
        .unwrap();
    let linear = FakeLinear::new(Vec::new());
    assert_eq!(sync(&db, &linear).await["createdInRemote"], 1);
    assert_eq!(linear.remote.lock().unwrap().creates[0]["title"], "Write the migration");
    let card = task(&db, "select * from project_tasks where id = 'ptask_local'").await;
    assert_eq!((card["external_source"].as_str(), card["external_identifier"].as_str(), card["status"].as_str()), (Some("linear"), Some("ENG-1"), Some("planned")));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_without_a_team_fails_its_sync_with_the_reason() {
    let Some((database, db)) = seeded().await else { return };
    sqlx::query(r#"update project_integrations set config = '{"apiKey":"lin_api_test"}' where id = 'int_1'"#).execute(&db).await.unwrap();
    let error = sync_integration(&db, &FakeLinear::new(Vec::new()), "int_1", None, None).await.unwrap_err();
    assert_eq!(error.to_string(), "Linear is not configured: add the team id (or team key) for this project.");
    let wrong = sync_integration(&db, &FakeLinear::new(Vec::new()), "int_1", Some("proj_other"), None).await.unwrap_err();
    assert_eq!(wrong.to_string(), "The integration does not belong to this project");
    close(database, db).await;
}
