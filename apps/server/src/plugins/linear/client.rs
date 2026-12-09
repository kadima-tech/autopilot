//! Linear's GraphQL API (`createLinearClient`): one connection's key, the
//! queries the sync and the claim need, and the raw query the agent tools
//! pass through. The request goes through [`Graphql`], so the tests answer
//! for Linear.

use autopilot_contracts::js;
use futures_util::future::BoxFuture;
use serde_json::{json, Map, Value};

pub const LINEAR_API_URL: &str = "https://api.linear.app/graphql";

/// How a GraphQL request reaches Linear: the key and the body, answered with
/// the HTTP status and the parsed body (`{}` when it is not JSON).
pub trait Graphql: Sync {
    fn post<'a>(&'a self, api_key: &'a str, body: Value) -> BoxFuture<'a, Result<(u16, Value), String>>;
}

pub struct LiveGraphql;

impl Graphql for LiveGraphql {
    fn post<'a>(&'a self, api_key: &'a str, body: Value) -> BoxFuture<'a, Result<(u16, Value), String>> {
        Box::pin(async move {
            // Linear personal API keys are sent raw; OAuth tokens use Bearer.
            let response = crate::http::client()
                .post(LINEAR_API_URL)
                .header("content-type", "application/json")
                .header("authorization", api_key)
                .body(body.to_string())
                .send()
                .await
                .map_err(|err| err.to_string())?;
            let status = response.status().as_u16();
            let text = response.text().await.unwrap_or_default();
            Ok((status, serde_json::from_str(&text).unwrap_or_else(|_| json!({}))))
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub id: String,
    pub name: String,
    pub email: Option<String>,
}

impl User {
    pub fn json(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "email": self.email })
    }
}

/// An issue as the sync reads it (`LinearIssue`).
#[derive(Debug, Clone)]
pub struct Issue {
    pub id: String,
    pub identifier: String,
    pub number: f64,
    pub title: String,
    pub description: Option<String>,
    pub url: String,
    pub updated_at: String,
    pub priority: Option<f64>,
    pub state: Option<State>,
    pub assignee: Option<User>,
    /// `{ id, key, name }`, as the card's metadata keeps it.
    pub team: Value,
}

fn string(value: &Value, key: &str) -> String {
    js::to_string(value.get(key)).unwrap_or_default()
}

fn optional_text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn present(value: &Value, key: &str) -> Option<Value> {
    value.get(key).filter(|found| js::truthy(Some(found))).cloned()
}

fn state_of(value: &Value) -> State {
    State { id: string(value, "id"), name: string(value, "name"), kind: string(value, "type") }
}

fn user_of(value: &Value) -> User {
    User { id: string(value, "id"), name: string(value, "name"), email: optional_text(value, "email") }
}

/// `mapLinearIssue`.
fn issue_of(node: &Value) -> Issue {
    Issue {
        id: string(node, "id"),
        identifier: string(node, "identifier"),
        number: js::to_number(Some(node.get("number").unwrap_or(&json!(0)))),
        title: string(node, "title"),
        description: optional_text(node, "description"),
        url: string(node, "url"),
        updated_at: string(node, "updatedAt"),
        priority: node.get("priority").and_then(Value::as_f64),
        state: present(node, "state").map(|state| state_of(&state)),
        assignee: present(node, "assignee").map(|user| user_of(&user)),
        team: present(node, "team").map_or(Value::Null, |team| {
            json!({ "id": string(&team, "id"), "key": team.get("key").cloned().unwrap_or(Value::Null), "name": team.get("name").cloned().unwrap_or(Value::Null) })
        }),
    }
}

const ISSUE_FIELDS: &str = "
  id
  identifier
  number
  title
  description
  url
  updatedAt
  priority
  state { id name type }
  assignee { id name email }
  team { id key name }
";

/// GraphQL's errors as one message, or `None` when there are none.
fn first_error(payload: &Value) -> Option<String> {
    let errors = payload.get("errors").and_then(Value::as_array).filter(|errors| !errors.is_empty())?;
    Some(errors.iter().map(|error| error.get("message").and_then(Value::as_str).map_or_else(|| error.to_string(), str::to_string)).collect::<Vec<_>>().join("; "))
}

/// One connection's client.
pub struct LinearClient<'a> {
    pub api_key: String,
    pub graphql: &'a dyn Graphql,
}

impl LinearClient<'_> {
    /// A GraphQL document's `data`, or why Linear refused it.
    pub async fn query(&self, document: &str, variables: Value) -> Result<Value, String> {
        let body = json!({ "query": document, "variables": variables });
        let (status, payload) = self.graphql.post(&self.api_key, body).await.map_err(|err| format!("Could not reach Linear: {err}"))?;
        if !(200..300).contains(&status) {
            return Err(format!("Linear rejected the request: {}", first_error(&payload).unwrap_or_else(|| format!("HTTP {status}"))));
        }
        if let Some(error) = first_error(&payload) {
            return Err(format!("Linear rejected the request: {error}"));
        }
        Ok(payload.get("data").cloned().unwrap_or(Value::Null))
    }

    pub async fn viewer(&self) -> Result<User, String> {
        let data = self.query("query Viewer { viewer { id name email } }", json!({})).await?;
        let viewer = &data["viewer"];
        if !js::truthy(viewer.get("id")) {
            return Err("Linear did not return the authenticated user".into());
        }
        Ok(user_of(viewer))
    }

    /// The user the connection names (`resolveUser`), or `None`.
    pub async fn user(&self, id: &str) -> Result<Option<User>, String> {
        let data = self.query("query User($id: String!) { user(id: $id) { id name email } }", json!({ "id": id })).await?;
        Ok(Some(&data["user"]).filter(|user| js::truthy(user.get("id"))).map(user_of))
    }

    pub async fn workflow_states(&self, team_id: &str) -> Result<Vec<State>, String> {
        let data = self
            .query("query TeamStates($teamId: String!) {\n  team(id: $teamId) { id states { nodes { id name type } } }\n}", json!({ "teamId": team_id }))
            .await?;
        Ok(data.pointer("/team/states/nodes").and_then(Value::as_array).into_iter().flatten().map(state_of).collect())
    }

    /// Every issue of a team, newest update first, or the first `max`. Linear
    /// pages with an opaque cursor and caps a page at 250; 100 keeps answers small.
    pub async fn issues(&self, team_id: &str, max: Option<usize>) -> Result<Vec<Issue>, String> {
        let max = max.map(|max| max.max(1));
        let page_size = max.unwrap_or(100).min(100);
        let document = format!(
            "query TeamIssues($teamId: ID!, $after: String, $first: Int!) {{\n  issues(\n    first: $first\n    after: $after\n    filter: {{ team: {{ id: {{ eq: $teamId }} }} }}\n    orderBy: updatedAt\n  ) {{\n    nodes {{ {ISSUE_FIELDS} }}\n    pageInfo {{ hasNextPage endCursor }}\n  }}\n}}"
        );
        let mut issues: Vec<Issue> = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let data = self.query(&document, json!({ "teamId": team_id, "after": after, "first": page_size })).await?;
            issues.extend(data.pointer("/issues/nodes").and_then(Value::as_array).into_iter().flatten().map(issue_of));
            if max.is_some_and(|max| issues.len() >= max) || data.pointer("/issues/pageInfo/hasNextPage") != Some(&Value::Bool(true)) {
                break;
            }
            let cursor = data.pointer("/issues/pageInfo/endCursor").filter(|cursor| js::truthy(Some(cursor))).and_then(|cursor| js::to_string(Some(cursor)));
            match cursor {
                Some(cursor) if Some(&cursor) != after.as_ref() => after = Some(cursor),
                _ => break,
            }
        }
        if let Some(max) = max {
            issues.truncate(max);
        }
        Ok(issues)
    }

    /// `issueUpdate` with the fields `input` sets.
    pub async fn update_issue(&self, id: &str, input: Map<String, Value>) -> Result<Issue, String> {
        let document = format!(
            "mutation IssueUpdate($id: String!, $input: IssueUpdateInput!) {{\n  issueUpdate(id: $id, input: $input) {{ success issue {{ {ISSUE_FIELDS} }} }}\n}}"
        );
        let data = self.query(&document, json!({ "id": id, "input": input })).await?;
        let updated = &data["issueUpdate"];
        if updated["success"] != Value::Bool(true) || !js::truthy(updated.get("issue")) {
            return Err("Linear did not update the issue".into());
        }
        Ok(issue_of(&updated["issue"]))
    }

    /// `issueCreate`; a field left `None` is not sent.
    pub async fn create_issue(&self, team_id: &str, title: &str, description: Option<&str>, state_id: Option<&str>, assignee_id: Option<&str>) -> Result<Issue, String> {
        let mut input = json!({ "teamId": team_id, "title": title });
        for (key, value) in [("description", description), ("stateId", state_id), ("assigneeId", assignee_id)] {
            if let Some(value) = value {
                input[key] = json!(value);
            }
        }
        let document = format!("mutation IssueCreate($input: IssueCreateInput!) {{\n  issueCreate(input: $input) {{ success issue {{ {ISSUE_FIELDS} }} }}\n}}");
        let data = self.query(&document, json!({ "input": input })).await?;
        let created = &data["issueCreate"];
        if created["success"] != Value::Bool(true) || !js::truthy(created.get("issue")) {
            return Err("Linear did not create the issue".into());
        }
        Ok(issue_of(&created["issue"]))
    }

    /// The id of the team with this key (`resolveTeamId`).
    pub async fn team_id(&self, team_key: &str) -> Result<String, String> {
        let data = self.query("query TeamsByKey { teams { nodes { id key } } }", json!({})).await?;
        data.pointer("/teams/nodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|team| string(team, "key").to_lowercase() == team_key.to_lowercase())
            .map(|team| string(team, "id"))
            .ok_or_else(|| format!("Linear team \"{team_key}\" was not found"))
    }
}
