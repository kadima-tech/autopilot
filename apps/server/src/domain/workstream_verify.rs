//! `workstream.verify`: run one of the project's playbook operations in a
//! workstream's checkout for a reviewer, on a connected computer. Port of
//! `verifyWorkstream`, `keepVerifyResult`, `verifyStateOf` and
//! `verifyCommand`. It runs here when this server holds the workers' sockets
//! and the plugins (the forge credential a prepared checkout needs is sealed
//! by the plugin host); otherwise the TypeScript command runs it.

use std::collections::HashMap;
use std::sync::Arc;

use autopilot_contracts::commands::WorkstreamVerify;
use autopilot_contracts::visual_evidence::screenshot_caption;
use serde_json::{json, Value};

use crate::domain::agent_tools::{publish_run_image, ImageInput};
use crate::domain::app_settings::effective_configuration;
use crate::domain::checkout_provisioning::{self as provisioning, ActivityPatch, ActivityWriter, CheckoutPlan};
use crate::domain::hosted_commands::Reach;
use crate::domain::project_playbook::project_playbook;
use crate::domain::worker_hub::{ExecAnswer, ExecRequest, WORKSPACE_EXEC_TIMEOUT_MS};

/// `verifyCommand`: the command a playbook gives for an action, or why it has none.
fn verify_command(playbook: &HashMap<&'static str, String>, action: &str) -> Result<String, String> {
    let (field, doing) = match action {
        "test" => ("test", "run the tests"),
        "run" => ("run", "run the app"),
        "fake" => ("runFake", "run the app with fake data"),
        "real" => ("runReal", "run the app with real data"),
        _ => ("capture", "take a screenshot"),
    };
    playbook
        .get(field)
        .filter(|command| !command.is_empty())
        .cloned()
        .ok_or_else(|| format!("This project's playbook has no command to {doing}. Add `{field}` to the project's playbook."))
}

/// `verifyStateOf`: where the step ran, from the worker's own word; a missing
/// answer (a disconnect or a timeout) after preparing a checkout is an error,
/// and otherwise it ran in a checkout the computer already had.
fn verify_state_of(answer: &ExecAnswer, prepared: bool) -> &'static str {
    match answer.checkout.as_deref() {
        Some("existing") => "existing",
        Some("prepared") => "prepared",
        Some("no_checkout") => "no_checkout",
        Some("credential_unavailable") => "credential_unavailable",
        Some("stale") => "stale",
        Some("error") => "error",
        Some("busy") => "skipped",
        _ if prepared => "error",
        _ => "existing",
    }
}

fn refused(action: &str, state: &str, detail: &str, runtime: Option<(&str, &str)>) -> Value {
    let mut result = json!({ "action": action, "state": state, "detail": detail, "output": "", "imageUrl": null });
    if let Some((id, name)) = runtime {
        result["runtimeId"] = json!(id);
        result["runtimeName"] = json!(name);
    }
    json!({ "ok": false, "error": detail, "result": result })
}

fn unknown() -> Value {
    json!({ "ok": false, "error": "Unknown workstream" })
}

pub async fn verify(reach: &Reach<'_>, input: &WorkstreamVerify) -> anyhow::Result<Value> {
    let db = reach.db;
    let action = input.action.as_str();
    let configuration: Option<Option<Value>> =
        sqlx::query_scalar("select p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1")
            .bind(&input.workstream_id)
            .fetch_optional(db)
            .await?;
    let Some(configuration) = configuration else { return Ok(unknown()) };
    let playbook = project_playbook(&Value::Object(effective_configuration(db, &configuration.unwrap_or(Value::Null)).await?));
    let command = match verify_command(&playbook, action) {
        Ok(command) => command,
        Err(error) => return Ok(json!({ "ok": false, "error": error })),
    };
    let Some(hub) = reach.hub else { return Ok(json!({ "ok": false, "error": "No runtime is connected." })) };
    let live: Option<String> = sqlx::query_scalar("select id from runs where workstream_id = $1 and status in ('leased', 'running') limit 1")
        .bind(&input.workstream_id)
        .fetch_optional(db)
        .await?;
    if live.is_some() {
        return Ok(refused(action, "skipped", "An agent is working on this right now. Verify runs once its run ends.", None));
    }
    if !provisioning::begin_activity(db, &input.workstream_id, action).await? {
        return Ok(refused(action, "skipped", "A Verify step is already running for this work. Wait for it to finish.", None));
    }
    let activity = ActivityWriter::start(db.clone(), input.workstream_id.clone());
    let mut lease: Option<String> = None;
    let answer = run_step(reach, hub, input, &command, &activity, &mut lease).await;
    if let Some(lease) = lease {
        provisioning::end_lease(db, &lease).await?;
    }
    activity.end().await;
    answer
}

async fn run_step(
    reach: &Reach<'_>,
    hub: &crate::domain::worker_hub::WorkerHub,
    input: &WorkstreamVerify,
    command: &str,
    activity: &ActivityWriter,
    lease: &mut Option<String>,
) -> anyhow::Result<Value> {
    let (db, action) = (reach.db, input.action.as_str());
    let Some(request) = provisioning::load_checkout_request(db, reach.data_dir, &input.workstream_id).await? else { return Ok(unknown()) };
    if let Some(error) = provisioning::provisioner_refusal() {
        return Ok(refused(action, "error", &error, None));
    }
    let runtimes = hub.verify_runtimes().await?;
    let planned = match provisioning::plan(db, reach.host, &request, &runtimes, WORKSPACE_EXEC_TIMEOUT_MS).await? {
        CheckoutPlan::Ready(planned) => planned,
        CheckoutPlan::Refused { state, detail } => return Ok(refused(action, state, &detail, None)),
    };
    lease.clone_from(&planned.lease_id);
    let runtime = (planned.runtime_id.as_str(), planned.runtime_name.as_str());
    if planned.checkout.is_some() {
        let detail = format!("Preparing a checkout on {}", planned.runtime_name);
        activity.write(ActivityPatch { state: Some("preparing"), runtime_name: Some(planned.runtime_name.clone()), detail: Some(detail) }).await;
    } else {
        activity.write(ActivityPatch { runtime_name: Some(planned.runtime_name.clone()), ..ActivityPatch::default() }).await;
    }
    let run: Option<(String, String)> = sqlx::query_as("select id, workstream_id from runs where workstream_id = $1 order by created_at desc limit 1")
        .bind(&input.workstream_id)
        .fetch_optional(db)
        .await?;
    let writer = activity.clone();
    let progress = Arc::new(move |detail: String| {
        // The last line names the prepared commit; the command runs after it.
        let state = if detail.starts_with("Prepared ") { "running" } else { "preparing" };
        writer.update(ActivityPatch { state: Some(state), runtime_name: None, detail: Some(detail) });
    });
    let answer = hub
        .exec_in_workspace(ExecRequest {
            runtime_id: Some(&planned.runtime_id),
            workstream_id: &input.workstream_id,
            action,
            command,
            workspace: planned.workspace.as_deref(),
            workspace_on_runtime: false,
            route: input.route.as_deref(),
            timeout_ms: WORKSPACE_EXEC_TIMEOUT_MS,
            checkout: planned.checkout.clone(),
            on_progress: Some(progress),
        })
        .await;
    let state = verify_state_of(&answer, planned.checkout.is_some());
    if state != "existing" && state != "prepared" {
        return Ok(refused(action, state, &answer.detail, Some(runtime)));
    }
    keep_result(reach, input, run, answer, state, runtime).await
}

/// `keepVerifyResult`: a capture's screenshot kept as the latest run's published image, and the step's answer.
async fn keep_result(reach: &Reach<'_>, input: &WorkstreamVerify, run: Option<(String, String)>, answer: ExecAnswer, state: &str, runtime: (&str, &str)) -> anyhow::Result<Value> {
    let mut image_url = Value::Null;
    let mut image_error: Option<String> = None;
    if let (Some(shot), Some((run_id, workstream_id))) = (&answer.screenshot, &run) {
        let field = |key: &str| shot.get(key).and_then(Value::as_str).map(str::to_string);
        let data = field("data").unwrap_or_default();
        let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data.as_bytes()).unwrap_or_default();
        let route = input.route.as_deref().filter(|route| !route.is_empty());
        let caption = match crate::domain::png_evidence::png_size(&bytes) {
            Some((width, height)) => screenshot_caption(&[route.unwrap_or("the workstream surface"), &format!("{width}×{height}"), "reviewer capture"]),
            None => route.map_or_else(|| "Screenshot".into(), |route| format!("Screenshot of {route}")),
        };
        let image = ImageInput { name: field("name"), mime_type: field("mimeType"), data: Some(data), caption: Some(caption), source: Some("verify".into()) };
        match publish_run_image(reach.db, reach.data_dir, run_id, workstream_id, &image).await? {
            Ok(published) => image_url = published.get("url").and_then(Value::as_str).filter(|url| !url.is_empty()).map_or(Value::Null, |url| json!(url)),
            Err(refusal) => image_error = Some(refusal.error),
        }
    }
    let output = answer.output.clone().unwrap_or_default();
    let mut result = json!({
        "action": input.action.as_str(), "state": state, "runtimeId": runtime.0, "runtimeName": runtime.1,
        "detail": answer.detail, "output": output, "imageUrl": image_url,
    });
    if let Some(error) = image_error.filter(|error| !error.is_empty()) {
        result["imageError"] = json!(error);
    }
    if !answer.ok {
        let error: Vec<&str> = [answer.detail.as_str(), output.as_str()].into_iter().filter(|part| !part.is_empty()).collect();
        return Ok(json!({ "ok": false, "error": error.join("\n"), "result": result }));
    }
    Ok(json!({ "ok": true, "result": result }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worker_says_where_a_step_ran_and_silence_depends_on_preparing() {
        let said = |checkout: Option<&str>| ExecAnswer { checkout: checkout.map(str::to_string), ..ExecAnswer::default() };
        assert_eq!(verify_state_of(&said(Some("prepared")), false), "prepared");
        assert_eq!(verify_state_of(&said(Some("busy")), true), "skipped");
        assert_eq!(verify_state_of(&said(Some("odd")), true), "error");
        assert_eq!(verify_state_of(&said(None), false), "existing");
    }

    #[test]
    fn a_playbook_without_the_command_says_which_field_to_add() {
        let playbook = HashMap::from([("runFake", "npm run fake".to_string())]);
        assert_eq!(verify_command(&playbook, "fake").as_deref(), Ok("npm run fake"));
        assert_eq!(
            verify_command(&playbook, "real"),
            Err("This project's playbook has no command to run the app with real data. Add `runReal` to the project's playbook.".to_string())
        );
    }
}
