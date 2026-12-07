//! The project's Linear connection, passed through to its agents. The key
//! stays on the control plane: an agent sends a GraphQL document and gets
//! Linear's data back. Three tools, granted by role like every tool:
//!
//! - `read`: queries only; a mutation or subscription is refused.
//! - `comment`: add a comment to one issue.
//! - `write`: any document, mutations included.
//!
//! By default an engineer reads and comments, and the project manager (and
//! its breakouts) also writes.

use anyhow::{bail, Result};
use autopilot_contracts::js;
use serde_json::{json, Value};

use super::client::{Graphql, LinearClient};
use super::{LinearConfig, LINEAR_PLUGIN_ID};
use crate::plugins::native::{param, plugin_log, NativeTool};

/// Larger answers are refused with a hint, so one query cannot flood an agent's context.
pub const TOOL_RESULT_MAX: usize = 100_000;

const READ_USAGE: &str = r#"autopilot tool autopilot.linear.read '{"query":"query($id: String!) { issue(id: $id) { identifier title description state { name } comments { nodes { body user { name } } } } }","variables":{"id":"ENG-12"}}' — runs a GraphQL query against Linear's API with the project's connection and returns {data}. An issue id may be its identifier (ENG-12). Mutations are refused here."#;
const COMMENT_USAGE: &str = r#"autopilot tool autopilot.linear.comment '{"issue":"ENG-12","body":"Markdown comment"}' — posts the comment as the project's Linear connection and returns {issue, comment:{id,url}}."#;
const WRITE_USAGE: &str = r#"autopilot tool autopilot.linear.write '{"query":"mutation($id: String!, $input: IssueUpdateInput!) { issueUpdate(id: $id, input: $input) { success issue { identifier state { name } } } }","variables":{"id":"ENG-12","input":{"title":"New title"}}}' — runs a GraphQL query or mutation against Linear's API with the project's connection and returns {data}. Issues synced to the board follow on the next sync."#;

pub fn declared() -> Vec<NativeTool> {
    let variables = || param("variables", "object", "The document's variables.", false);
    vec![
        NativeTool {
            id: "read",
            name: "Read Linear",
            description: "Query the project's Linear workspace (issues, comments, projects, cycles, teams) with its existing connection. Read only.",
            usage: READ_USAGE,
            permission: "linear:read",
            parameters: json!([param("query", "string", "A GraphQL query document (no mutations).", true), variables()]),
            roles: &["engineering", "pm", "breakout"],
            checks_availability: true,
        },
        NativeTool {
            id: "comment",
            name: "Comment on a Linear issue",
            description: "Add a comment to one issue in the project's Linear workspace.",
            usage: COMMENT_USAGE,
            permission: "linear:comment",
            parameters: json!([
                param("issue", "string", "The issue's identifier (ENG-12) or id.", true),
                param("body", "string", "The comment, in Markdown.", true),
            ]),
            roles: &["engineering", "pm", "breakout"],
            checks_availability: true,
        },
        NativeTool {
            id: "write",
            name: "Change Linear",
            description: "Run any GraphQL query or mutation against the project's Linear workspace with its existing connection: create, update and move issues, projects and cycles.",
            usage: WRITE_USAGE,
            permission: "linear:write",
            parameters: json!([param("query", "string", "A GraphQL query or mutation document.", true), variables()]),
            roles: &["pm", "breakout"],
            checks_availability: true,
        },
    ]
}

/// The operation types a GraphQL document defines (`graphqlOperationTypes`).
/// Only the top level counts, outside strings, comments, selection sets and
/// argument lists, so a field or argument called `mutation` is not one.
pub fn operation_types(document: &str) -> Vec<&'static str> {
    let chars: Vec<char> = document.chars().collect();
    let starts = |at: usize, text: &str| text.chars().enumerate().all(|(offset, ch)| chars.get(at + offset) == Some(&ch));
    let mut types: Vec<&'static str> = Vec::new();
    let mut add = |kind: &'static str| {
        if !types.contains(&kind) {
            types.push(kind);
        }
    };
    let (mut depth, mut index, mut start_of_definition) = (0usize, 0usize, true);
    while index < chars.len() {
        let ch = chars[index];
        if ch == '#' {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if ch == '"' {
            let block = starts(index, "\"\"\"");
            index += if block { 3 } else { 1 };
            while index < chars.len() {
                if block && starts(index, "\"\"\"") {
                    index += 3;
                    break;
                }
                if !block && chars[index] == '\\' {
                    index += 2;
                    continue;
                }
                if !block && chars[index] == '"' {
                    index += 1;
                    break;
                }
                index += 1;
            }
            continue;
        }
        if matches!(ch, '{' | '(' | '[') {
            // A selection set opened at the top level with no keyword is a query.
            if depth == 0 && ch == '{' && start_of_definition {
                add("query");
            }
            depth += 1;
            index += 1;
            continue;
        }
        if matches!(ch, '}' | ')' | ']') {
            depth = depth.saturating_sub(1);
            if depth == 0 && ch == '}' {
                start_of_definition = true;
            }
            index += 1;
            continue;
        }
        if ch.is_ascii_alphabetic() || ch == '_' {
            let mut end = index + 1;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            if depth == 0 && start_of_definition {
                let word: String = chars[index..end].iter().collect();
                match word.as_str() {
                    "query" => add("query"),
                    "mutation" => add("mutation"),
                    "subscription" => add("subscription"),
                    _ => {}
                }
                start_of_definition = false;
            }
            index = end;
            continue;
        }
        index += 1;
    }
    types
}

/// The document and its variables, or what the agent should pass instead.
fn graphql_input(input: &Value) -> Result<(String, Value), Value> {
    let query = input.get("query").and_then(Value::as_str).map(js::trim).unwrap_or_default().to_string();
    if query.is_empty() {
        return Err(json!({ "error": "Pass the GraphQL document as query." }));
    }
    let variables = match input.get("variables") {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(text)) => serde_json::from_str(text).map_err(|_| json!({ "error": "variables must be a JSON object." }))?,
        Some(other) => other.clone(),
    };
    if !variables.is_object() {
        return Err(json!({ "error": "variables must be a JSON object." }));
    }
    Ok((query, variables))
}

fn bounded(data: Value) -> Value {
    let size = js::length(&data.to_string());
    if size <= TOOL_RESULT_MAX {
        return json!({ "data": data });
    }
    json!({ "error": format!("Linear answered with {size} characters, more than the {TOOL_RESULT_MAX} an agent is sent. Select fewer fields or pass first: to page.") })
}

fn no_connection() -> Value {
    json!({ "state": "no_connection", "error": "This project has no Linear connection with an API key. It is connected in the project's integrations." })
}

async fn query(client: &LinearClient<'_>, document: String, variables: Value) -> Result<Value> {
    client.query(&document, variables).await.map_err(anyhow::Error::msg)
}

/// One tool's answer for the calling project's connection (`config`, `None` without one).
pub async fn call(tool_id: &str, input: &Value, config: Option<&LinearConfig>, graphql: &dyn Graphql) -> Result<Value> {
    let client = config.map(|config| LinearClient { api_key: config.api_key.clone(), graphql });
    match tool_id {
        "read" => {
            let (document, variables) = match graphql_input(input) {
                Ok(parsed) => parsed,
                Err(answer) => return Ok(answer),
            };
            let types = operation_types(&document);
            if types.contains(&"mutation") || types.contains(&"subscription") {
                return Ok(json!({
                    "state": "refused",
                    "error": "This tool only reads. Changing Linear needs the autopilot.linear.write tool, which this agent is not granted; to leave a note on an issue use autopilot.linear.comment.",
                }));
            }
            let Some(client) = &client else { return Ok(no_connection()) };
            Ok(bounded(query(client, document, variables).await?))
        }
        "comment" => {
            let field = |key: &str| input.get(key).and_then(Value::as_str).map(js::trim).unwrap_or_default().to_string();
            let (issue, body) = (field("issue"), field("body"));
            if issue.is_empty() || body.is_empty() {
                return Ok(json!({ "error": "Pass the issue (ENG-12 or its id) and the comment body." }));
            }
            let Some(client) = &client else { return Ok(no_connection()) };
            let found = query(client, "query CommentIssue($id: String!) { issue(id: $id) { id identifier } }".into(), json!({ "id": issue })).await?;
            let Some(found) = found.get("issue").filter(|found| js::truthy(found.get("id"))) else {
                return Ok(json!({ "state": "not_found", "error": format!("Linear has no issue \"{issue}\" this connection can see.") }));
            };
            let document = "mutation AgentComment($input: CommentCreateInput!) {\n  commentCreate(input: $input) { success comment { id url } }\n}";
            let created = query(client, document.into(), json!({ "input": { "issueId": found["id"], "body": body } })).await?;
            let created = &created["commentCreate"];
            if created["success"] != Value::Bool(true) || !js::truthy(created.get("comment")) {
                bail!("Linear did not create the comment");
            }
            let identifier = js::to_string(found.get("identifier")).unwrap_or_default();
            plugin_log(LINEAR_PLUGIN_ID, &format!("commented on {identifier}"));
            Ok(json!({ "issue": identifier, "comment": created["comment"] }))
        }
        "write" => {
            let (document, variables) = match graphql_input(input) {
                Ok(parsed) => parsed,
                Err(answer) => return Ok(answer),
            };
            let Some(client) = &client else { return Ok(no_connection()) };
            let mutation = operation_types(&document).contains(&"mutation");
            let result = query(client, document, variables).await?;
            if mutation {
                plugin_log(LINEAR_PLUGIN_ID, "ran a Linear mutation");
            }
            Ok(bounded(result))
        }
        _ => bail!("This plugin has no tool \"{tool_id}\"."),
    }
}
