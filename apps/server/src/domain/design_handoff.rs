//! The pinned design a design-gated ticket's worker is handed at kick-off:
//! resolving the pinned design, the unpinned gate, the chosen option's mock,
//! materialising the artifact under `.autopilot/design` in the worktree, and
//! the workflow check that an approved design reaches engineering (which the
//! canvas's approval asks too), and `design.approved`, which the approval
//! sends along the workflow so the implementation ticket starts.

use std::path::{Path, PathBuf};

use anyhow::anyhow;
use autopilot_contracts::js;
use autopilot_contracts::project_workflow::{project_workflow, ProjectWorkflow};
use autopilot_contracts::schema::js_to_number;
use autopilot_contracts::workflow_events::{node_emits, route_workflow_event};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::node_row;
use crate::domain::project_task_start::design_skip_from_row;

const SCRATCH_PATTERN: &str = ".autopilot/";
/// The run state a design-gated ticket ends in when its design cannot be handed over.
pub const DESIGN_MISSING: &str = "design_missing";
const RECOVERY: &str = "Re-attach the approved pinned spec from its design ticket, or clear Needs design, before starting a worker.";

/// `DesignMissingError`: the lease is never granted, and the run is recorded
/// with `code` (`design_missing`) and `message`.
#[derive(Debug, Clone, PartialEq)]
pub struct DesignMissing {
    /// `missing`, `unpinned` or `unreadable`.
    pub kind: &'static str,
    pub message: String,
    pub code: String,
}

impl DesignMissing {
    fn new(kind: &'static str, detail: String) -> DesignMissing {
        DesignMissing { kind, message: format!("Missing design: {detail}"), code: DESIGN_MISSING.to_string() }
    }
}

type Row = Map<String, Value>;

struct ResolvedPinnedDesign {
    review_id: String,
    version_id: String,
    version: f64,
    title: String,
    mode: &'static str,
    format: &'static str,
    body: String,
    mock: Option<String>,
}

fn text(row: &Row, key: &str) -> String {
    js::to_string(row.get(key)).unwrap_or_else(|| "undefined".into())
}

fn present(row: &Row, key: &str) -> Option<String> {
    row.get(key).filter(|value| !value.is_null()).map(|value| js::to_string(Some(value)).unwrap_or_default())
}

fn parse_artifact(value: Option<&Value>) -> Option<Map<String, Value>> {
    match value? {
        Value::String(text) => match serde_json::from_str(text) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        },
        Value::Object(map) => Some(map.clone()),
        _ => None,
    }
}

fn normalize_mode(value: Option<&Value>) -> &'static str {
    match value.and_then(Value::as_str) {
        Some("html-prototype") => "html-prototype",
        Some("generated-image") => "generated-image",
        _ => "annotated-spec",
    }
}

fn safe_segment(value: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
            in_run = false;
        } else if !in_run {
            out.push('-');
            in_run = true;
        }
    }
    let trimmed: String = out.trim_matches('-').chars().take(90).collect();
    if trimmed.is_empty() { "design".into() } else { trimmed }
}

fn read_pinned_spec_marker(text: &str) -> Option<(String, String)> {
    static MARKER: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"<!-- design-spec:([A-Za-z0-9_-]+):([A-Za-z0-9_-]+) -->").expect("static pattern"));
    MARKER.captures(text).map(|found| (found[1].to_string(), found[2].to_string()))
}

async fn one(db: &PgPool, sql: &str, binds: &[&str]) -> sqlx::Result<Option<Row>> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    Ok(query.fetch_optional(db).await?.as_ref().map(node_row))
}

/// Why a ticket with no resolvable pin still may not start, or `None` when it is not design-gated.
async fn unpinned_gate(db: &PgPool, ticket: &Row) -> sqlx::Result<Option<DesignMissing>> {
    if present(ticket, "kind").unwrap_or_else(|| "feature".into()) == "design" {
        return Ok(None);
    }
    if !design_skip_from_row(ticket).is_null() {
        return Ok(None);
    }
    let design = one(
        db,
        "select * from project_tasks where kind = 'design' and design_for_task_id = $1 order by created_at asc limit 1",
        &[&text(ticket, "id")],
    )
    .await?;
    if let Some(design) = design {
        if text(&design, "status") == "cancelled" {
            return Ok(None);
        }
        return Ok(Some(DesignMissing::new(
            "unpinned",
            format!(
                "this ticket is gated on design \"{}\" (`{}`), which has no approved, pinned spec. Approve the design and pin its spec, or skip the design pass, before starting a worker.",
                text(&design, "title"),
                text(&design, "id")
            ),
        )));
    }
    if ticket.get("needs_design") != Some(&Value::Bool(true)) {
        return Ok(None);
    }
    Ok(Some(DesignMissing::new(
        "missing",
        "this ticket is marked Needs design, but no design exists for it. Create and pin its design, or clear Needs design, before starting a worker.".into(),
    )))
}

fn unreadable_reference(version_id: Option<&str>, review_id: Option<&str>, detail: &str, kind: &'static str) -> DesignMissing {
    let reference = [version_id.map(|id| format!("version `{id}`")), review_id.map(|id| format!("design review `{id}`"))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" from ");
    let reference = if reference.is_empty() { String::new() } else { format!(" ({reference})") };
    DesignMissing::new(kind, format!("this ticket has a pinned design reference{reference}, but {detail} {RECOVERY}"))
}

/// The HTML of the option the reviewer chose, when the pinned spec is written text.
async fn chosen_mock(db: &PgPool, review_id: &str, spec: &Map<String, Value>) -> sqlx::Result<Option<String>> {
    if spec.get("format").and_then(Value::as_str) == Some("html") {
        return Ok(None);
    }
    let meta = parse_artifact(spec.get("meta")).unwrap_or_default();
    let option_id = meta.get("optionId").filter(|value| !value.is_null()).or_else(|| meta.get("directionId"));
    let Some(option_id) = option_id.and_then(Value::as_str).filter(|id| !id.is_empty()) else { return Ok(None) };
    let versions: Vec<(i32, Option<Value>)> =
        sqlx::query_as("select version, artifact from design_versions where review_id = $1 and stage = 'directions' order by version desc")
            .bind(review_id)
            .fetch_all(db)
            .await?;
    let iteration = js_to_number(meta.get("iteration"));
    let source = versions.iter().find(|(version, _)| f64::from(*version) == iteration);
    for (_, artifact) in source.into_iter().chain(versions.iter()) {
        let options = parse_artifact(artifact.as_ref()).and_then(|artifact| artifact.get("options").and_then(Value::as_array).cloned()).unwrap_or_default();
        let html = options.iter().find(|option| option.get("id").and_then(Value::as_str) == Some(option_id)).and_then(|option| option.get("html")).and_then(Value::as_str);
        if let Some(html) = html.filter(|html| !js::trim(html).is_empty()) {
            return Ok(Some(html.to_string()));
        }
    }
    Ok(None)
}

/// `resolvePinnedDesign`: the one approved, pinned spec attached to a feature ticket.
async fn resolve_pinned_design(db: &PgPool, project_task_id: &str) -> sqlx::Result<Result<Option<ResolvedPinnedDesign>, DesignMissing>> {
    let Some(ticket) = one(db, "select * from project_tasks where id = $1", &[project_task_id]).await? else { return Ok(Ok(None)) };

    let marked = if present(&ticket, "design_spec_version_id").is_none() && present(&ticket, "design_spec_review_id").is_none() {
        read_pinned_spec_marker(&js::to_string(ticket.get("objective")).unwrap_or_default())
    } else {
        None
    };
    let marked_review = match &marked {
        Some((review_id, _)) => {
            one(db, "select id from design_reviews where id = $1 and project_id = $2", &[review_id, &js::to_string(ticket.get("project_id")).unwrap_or_default()])
                .await?
        }
        None => None,
    };
    let (declared_version_id, declared_review_id) = match (&marked, &marked_review) {
        (Some((review_id, version_id)), Some(_)) => (Some(version_id.clone()), Some(review_id.clone())),
        _ => (present(&ticket, "design_spec_version_id"), present(&ticket, "design_spec_review_id")),
    };

    let mut review: Option<Row> = None;
    let version_id: String;
    if declared_version_id.is_none() && declared_review_id.is_none() {
        review = one(
            db,
            "select * from design_reviews where design_for_task_id = $1 and pinned_spec_version_id is not null order by updated_at desc limit 1",
            &[project_task_id],
        )
        .await?;
        let Some(found) = &review else {
            return Ok(match unpinned_gate(db, &ticket).await? {
                Some(gate) => Err(gate),
                None => Ok(None),
            });
        };
        version_id = text(found, "pinned_spec_version_id");
    } else {
        if let Some(review_id) = &declared_review_id {
            review = one(db, "select * from design_reviews where id = $1", &[review_id]).await?;
            if review.is_none() {
                return Ok(Err(unreadable_reference(declared_version_id.as_deref(), Some(review_id), "that design review could not be found.", "unreadable")));
            }
        }
        match &declared_version_id {
            Some(declared) => version_id = declared.clone(),
            None => match review.as_ref().and_then(|review| present(review, "pinned_spec_version_id")) {
                Some(pinned) => version_id = pinned,
                None => {
                    return Ok(Err(unreadable_reference(
                        None,
                        declared_review_id.as_deref(),
                        "the design review has no approved pinned spec version attached.",
                        "unpinned",
                    )))
                }
            },
        }
    }

    let Some(version) = one(db, "select * from design_versions where id = $1", &[&version_id]).await? else {
        return Ok(Err(unreadable_reference(Some(&version_id), declared_review_id.as_deref(), "the pinned artifact could not be read.", "unreadable")));
    };
    if review.is_none() {
        review = one(db, "select * from design_reviews where id = $1", &[&text(&version, "review_id")]).await?;
    }
    let Some(review) = review else {
        return Ok(Err(unreadable_reference(Some(&version_id), declared_review_id.as_deref(), "its design review could not be found.", "unreadable")));
    };
    let review_id = text(&review, "id");
    if text(&version, "review_id") != review_id {
        return Ok(Err(unreadable_reference(
            Some(&version_id),
            Some(declared_review_id.as_deref().unwrap_or(&review_id)),
            "the pinned version belongs to a different design review.",
            "unreadable",
        )));
    }
    let Some(pinned) = present(&review, "pinned_spec_version_id").filter(|pinned| !pinned.is_empty()) else {
        return Ok(Err(unreadable_reference(Some(&version_id), Some(&review_id), "the design review has no approved pinned spec version attached.", "unpinned")));
    };
    if pinned != version_id {
        return Ok(Err(unreadable_reference(
            Some(&version_id),
            Some(&review_id),
            &format!("the referenced version is not the review's pinned version (`{pinned}`)."),
            "unpinned",
        )));
    }
    if text(&version, "status") != "approved" {
        let number = js_to_number(version.get("version").filter(|value| !value.is_null()).or(Some(&json!(0))));
        return Ok(Err(unreadable_reference(
            Some(&version_id),
            Some(&review_id),
            &format!("version {} has not been approved and pinned (status: {}).", js::number(number), text(&version, "status")),
            "unpinned",
        )));
    }
    if text(&version, "stage") != "spec" {
        return Ok(Err(unreadable_reference(Some(&version_id), Some(&review_id), "the pinned version is not a spec artifact.", "unreadable")));
    }
    let Some(artifact) = parse_artifact(version.get("artifact")) else {
        return Ok(Err(unreadable_reference(Some(&version_id), Some(&review_id), "the pinned artifact is missing or is not valid JSON.", "unreadable")));
    };
    let format = match artifact.get("format").and_then(Value::as_str) {
        Some("html") => "html",
        Some("markdown") => "markdown",
        _ => {
            return Ok(Err(unreadable_reference(
                Some(&version_id),
                Some(&review_id),
                "the pinned artifact format is not readable by a worker (expected markdown or html).",
                "unreadable",
            )))
        }
    };
    let body = artifact.get("body").and_then(Value::as_str).unwrap_or("").to_string();
    if js::trim(&body).is_empty() {
        return Ok(Err(unreadable_reference(Some(&version_id), Some(&review_id), "the pinned artifact has no readable body.", "unreadable")));
    }
    let title = match artifact.get("title").and_then(Value::as_str).map(js::trim).filter(|title| !title.is_empty()) {
        Some(title) => title.to_string(),
        None => present(&review, "title").unwrap_or_else(|| "Design spec".into()),
    };
    let version_number = js_to_number(version.get("version").filter(|value| !value.is_null()).or(Some(&json!(1))));
    let mock = chosen_mock(db, &review_id, &artifact).await?;
    Ok(Ok(Some(ResolvedPinnedDesign {
        review_id,
        version_id,
        version: version_number,
        title,
        mode: normalize_mode(version.get("mode")),
        format,
        body,
        mock,
    })))
}

/// `approvedDesignReachesEngineering`.
pub fn approved_design_reaches_engineering(workflow: &ProjectWorkflow, source_node_id: Option<&str>) -> bool {
    route_workflow_event(workflow, "design.approved", source_node_id).iter().any(|delivery| match delivery.capability.as_deref() {
        Some("engineering") => true,
        Some("discovery") => route_workflow_event(workflow, "ticket.ready", Some(delivery.to_id))
            .iter()
            .any(|next| next.capability.as_deref() == Some("engineering")),
        _ => false,
    })
}

/// The approving node of a handoff: the Design node for a review's own
/// gates and stages, the Canvas node for a proposal approved on a ticket's canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovedBy {
    Design,
    Canvas,
}

impl ApprovedBy {
    fn capability(self) -> &'static str {
        match self {
            ApprovedBy::Design => "design",
            ApprovedBy::Canvas => "canvas",
        }
    }
}

/// `design.approved` for a handed-off review, from the node that approved
/// it, carrying the implementation ticket the spec is pinned to. Engineering
/// (or a Discovery node in between) starts that ticket through the board's
/// start. The approval itself is already committed: a delivery that fails is
/// logged and leaves the ticket in the backlog, as before.
pub async fn announce_design_approved(reach: &crate::domain::hosted_commands::Reach<'_>, review_id: &str, by: ApprovedBy) {
    if let Err(error) = deliver_design_approved(reach, review_id, by).await {
        println!("[design] design.approved for {review_id} could not be delivered: {error:#}");
    }
}

async fn deliver_design_approved(reach: &crate::domain::hosted_commands::Reach<'_>, review_id: &str, by: ApprovedBy) -> anyhow::Result<()> {
    let review = sqlx::query_as::<_, (Option<String>, Option<String>, Option<String>, Option<String>)>(
        "select r.project_id, r.status, coalesce(r.handoff_project_task_id, r.design_for_task_id), r.project_task_id from design_reviews r where r.id = $1",
    )
    .bind(review_id)
    .fetch_optional(reach.db)
    .await?;
    let Some((Some(project_id), status, Some(task_id), design_task_id)) = review else { return Ok(()) };
    if status.as_deref() != Some("handed_off") {
        return Ok(());
    }
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_optional(reach.db).await?.flatten();
    crate::plugins::refresh_harness_registry(reach.db).await?;
    let view = project_workflow(&configuration.unwrap_or(Value::Null));
    let source_node_id = view
        .workflow
        .nodes
        .iter()
        .find(|node| node_emits(node, crate::domain::workflow_dispatch::DESIGN_APPROVED) && autopilot_contracts::workflow_events::node_agent_ref(node).and_then(autopilot_contracts::workflow_events::container_capability).as_deref() == Some(by.capability()))
        .map(|node| node.id.clone());
    let payload = json!({ "projectId": project_id, "taskId": task_id, "designTaskId": design_task_id, "reviewId": review_id, "actorId": by.capability() });
    let event = crate::domain::workflow_dispatch::WorkflowEvent { project_id, kind: crate::domain::workflow_dispatch::DESIGN_APPROVED.into(), source_node_id, payload };
    crate::domain::workflow_dispatch::deliver_workflow_event(reach, None, &event).await.map(drop)
}

/// `workflowHandsApprovedDesignsToEngineering`: some node that sends approved
/// designs reaches engineering; with none, from the entry.
pub fn workflow_hands_approved_designs_to_engineering(workflow: &ProjectWorkflow) -> bool {
    let sources: Vec<&str> = workflow.nodes.iter().filter(|node| node_emits(node, "design.approved")).map(|node| node.id.as_str()).collect();
    if sources.is_empty() {
        return approved_design_reaches_engineering(workflow, None);
    }
    sources.into_iter().any(|source| approved_design_reaches_engineering(workflow, Some(source)))
}

async fn approved_design_reaches_engineering_for(db: &PgPool, project_task_id: &str) -> anyhow::Result<()> {
    let Some(task) = one(db, "select project_id from project_tasks where id = $1", &[project_task_id]).await? else { return Ok(()) };
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1")
        .bind(js::to_string(task.get("project_id")).unwrap_or_default())
        .fetch_optional(db)
        .await?
        .flatten();
    crate::plugins::refresh_harness_registry(db).await?;
    let view = project_workflow(&configuration.unwrap_or(Value::Null));
    if workflow_hands_approved_designs_to_engineering(&view.workflow) {
        return Ok(());
    }
    Err(anyhow!(
        "This project's workflow does not deliver approved designs to an engineering node, directly or through discovery, so this run does not receive the pinned spec."
    ))
}

/// `.autopilot/` is platform input: keep it out of a harness that commits on its own.
async fn exclude_scratch_dir(worktree: &Path) {
    let Ok(output) = tokio::process::Command::new("git").args(["rev-parse", "--git-common-dir"]).current_dir(worktree).output().await else { return };
    if !output.status.success() {
        return;
    }
    let common = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if common.is_empty() {
        return;
    }
    let common_dir = if Path::new(&common).is_absolute() { PathBuf::from(&common) } else { worktree.join(&common) };
    let exclude_path = common_dir.join("info").join("exclude");
    let existing = tokio::fs::read_to_string(&exclude_path).await.unwrap_or_default();
    if existing.lines().any(|line| line.trim() == SCRATCH_PATTERN) {
        return;
    }
    if let Some(parent) = exclude_path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let separator = if !existing.is_empty() && !existing.ends_with('\n') { "\n" } else { "" };
    let _ = tokio::fs::write(&exclude_path, format!("{existing}{separator}{SCRATCH_PATTERN}\n")).await;
}

async fn write_snapshot(file: &Path, contents: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match tokio::fs::remove_file(file).await {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    tokio::fs::write(file, contents).await?;
    let _ = tokio::fs::set_permissions(file, std::fs::Permissions::from_mode(0o444)).await;
    Ok(())
}

struct DesignFiles {
    file: PathBuf,
    mock: Option<PathBuf>,
}

fn design_files(root: &Path, design: &ResolvedPinnedDesign) -> DesignFiles {
    let extension = if design.format == "html" { "html" } else { "md" };
    let dir = root.join(".autopilot").join("design").join(safe_segment(&design.review_id));
    let name = format!("{}-v{}", safe_segment(&design.version_id), js::number(design.version));
    DesignFiles { file: dir.join(format!("{name}.{extension}")), mock: design.mock.as_ref().map(|_| dir.join(format!("{name}-mock.html"))) }
}

fn relative(root: &Path, file: &Path) -> String {
    file.strip_prefix(root).unwrap_or(file).display().to_string()
}

/// `prepareDesignHandoff`: the design reference for one worker kick-off, or
/// `None` when the ticket has none. Without a worktree (a forge workspace) and
/// with `include_body`, the design travels inline under relative paths.
pub async fn prepare_design_handoff(
    db: &PgPool,
    project_task_id: Option<&str>,
    worktree_path: Option<&str>,
    include_body: bool,
) -> anyhow::Result<Result<Option<Value>, DesignMissing>> {
    let Some(project_task_id) = project_task_id.filter(|id| !id.is_empty()) else { return Ok(Ok(None)) };
    let design = match resolve_pinned_design(db, project_task_id).await? {
        Ok(Some(design)) => design,
        Ok(None) => return Ok(Ok(None)),
        Err(missing) => return Ok(Err(missing)),
    };
    approved_design_reaches_engineering_for(db, project_task_id).await?;
    let root = match worktree_path.map(js::trim).filter(|path| !path.is_empty()) {
        Some(path) => std::path::absolute(path)?,
        None => PathBuf::new(),
    };
    let has_root = !root.as_os_str().is_empty();
    if !has_root && !include_body {
        return Err(anyhow!(
            "This ticket has a pinned design (review `{}`, version `{}`), but this run has no worktree to materialise the artifact in. Start the ticket with a repository so the worker can read the design.",
            design.review_id,
            design.version_id
        ));
    }
    let files = design_files(&root, &design);
    if has_root {
        if let Some(parent) = files.file.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        exclude_scratch_dir(&root).await;
        write_snapshot(&files.file, &design.body).await?;
        if let (Some(mock_file), Some(mock)) = (&files.mock, &design.mock) {
            write_snapshot(mock_file, mock).await?;
        }
    }
    let mut reference = json!({
        "reviewId": design.review_id,
        "versionId": design.version_id,
        "version": js::number_value(design.version),
        "title": design.title,
        "mode": design.mode,
        "format": design.format,
        "path": files.file.display().to_string(),
    });
    if include_body {
        reference["relativePath"] = json!(relative(&root, &files.file));
        reference["body"] = json!(design.body);
    }
    if let (Some(mock_file), Some(mock)) = (&files.mock, &design.mock) {
        let mut entry = json!({ "path": mock_file.display().to_string() });
        if include_body {
            entry["relativePath"] = json!(relative(&root, mock_file));
            entry["body"] = json!(mock);
        }
        reference["mock"] = entry;
    }
    Ok(Ok(Some(reference)))
}

/// `buildWorkerKickoffTask`: the task half of a lease (`title`, `objective`,
/// `risk`, `attachments`) with the pinned design's reference as `design`; a
/// ticket without one keeps exactly the task it had.
pub async fn build_worker_kickoff_task(
    db: &PgPool,
    project_task_id: Option<&str>,
    worktree_path: Option<&str>,
    mut task: Map<String, Value>,
    include_body: bool,
) -> anyhow::Result<Result<Map<String, Value>, DesignMissing>> {
    match prepare_design_handoff(db, project_task_id, worktree_path, include_body).await? {
        Ok(Some(design)) => {
            task.insert("design".into(), design);
            Ok(Ok(task))
        }
        Ok(None) => Ok(Ok(task)),
        Err(missing) => Ok(Err(missing)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_and_references_read_as_typescript() {
        assert_eq!(safe_segment("rev 1/2::x"), "rev-1-2-x");
        assert_eq!(safe_segment("///"), "design");
        assert_eq!(read_pinned_spec_marker("x <!-- design-spec:rev_1:ver_2 --> y"), Some(("rev_1".into(), "ver_2".into())));
        assert_eq!(
            unreadable_reference(Some("ver_1"), Some("rev_1"), "the pinned artifact could not be read.", "unreadable").message,
            "Missing design: this ticket has a pinned design reference (version `ver_1` from design review `rev_1`), but the pinned artifact could not be read. Re-attach the approved pinned spec from its design ticket, or clear Needs design, before starting a worker."
        );
        assert_eq!(
            unreadable_reference(None, None, "x.", "unpinned").message,
            "Missing design: this ticket has a pinned design reference, but x. Re-attach the approved pinned spec from its design ticket, or clear Needs design, before starting a worker."
        );
    }

    #[test]
    fn the_default_workflow_hands_approved_designs_to_engineering() {
        assert!(workflow_hands_approved_designs_to_engineering(autopilot_contracts::project_workflow::default_project_workflow()));
    }

    #[test]
    fn an_approved_design_reaches_engineering_from_canvas_only_when_linked_on() {
        let mut through_canvas = autopilot_contracts::project_workflow::default_project_workflow().clone();
        through_canvas.nodes.retain(|node| node.id != "design");
        let link = |from: &str, to: &str, trigger: &str| serde_json::from_value(serde_json::json!({ "from": from, "to": to, "trigger": trigger })).expect("a link");
        through_canvas.links = vec![link("planning", "canvas", "design.requested"), link("canvas", "engineering", "design.approved")];
        assert!(approved_design_reaches_engineering(&through_canvas, Some("canvas")));
        assert!(workflow_hands_approved_designs_to_engineering(&through_canvas));
        through_canvas.links.truncate(1);
        assert!(!approved_design_reaches_engineering(&through_canvas, Some("canvas")));
        assert!(!workflow_hands_approved_designs_to_engineering(&through_canvas));
    }
}
