//! The project vault: a project's files (metadata only) and its
//! repositories' checkouts, every file's ciphertext for a vault-key rotation,
//! saving and removing a file (`project.vault.file.save`, `remove`) and
//! recording a checkout (`project.repository.linkCheckout`), and what a
//! workstream lease carries (`leaseProjectFiles`, `localSeedFor`). Port of
//! `apps/plugin-host/src/domain/project-vault.ts`, which keeps its copies for the
//! TypeScript grant and its own `localSourcesByRepo` for its in-process
//! project views.

use std::collections::HashMap;

use autopilot_contracts::commands::{ProjectRepositoryLinkCheckout, ProjectVaultFileRemove, ProjectVaultFileSave};
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::computers::short_host_name;
use autopilot_contracts::js;
use autopilot_contracts::project_vault::{
    LocalCheckoutInput,
    project_vault_path_error, ProjectVaultFileView, ProjectVaultView, RepositoryLocalSource, VaultRotationProjectFile, PROJECT_VAULT_MAX_FILES,
    PROJECT_VAULT_MAX_FILE_BYTES, PROJECT_VAULT_MAX_TOTAL_BYTES,
};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::iso;
use crate::domain::harness_credentials::vault_accepts_secrets;
use crate::domain::ids::new_id;
use crate::domain::settings_audit::{self, AuditInput, SETTINGS_ACTOR};
use crate::domain::vault::{stored_ciphertext, INSTALL_VAULT_ID};
use crate::domain::views::load_project_view;
use crate::stream;

const FILE_COLUMNS: &str = "f.id, f.repo_id, r.name as repo_name, f.rel_path, f.size, f.sha256, f.mode, f.source_machine, f.created_at, f.updated_at";

/// The name each known machine goes by: its worker's, else its app's.
async fn computer_names(db: &PgPool) -> sqlx::Result<HashMap<String, String>> {
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "select machine_id, name, host from (
           select machine_id, name, host, 0 as rank from runtimes where machine_id is not null
           union all
           select machine_id, name, host, 1 as rank from client_devices where machine_id is not null
         ) known order by rank desc",
    )
    .fetch_all(db)
    .await?;
    let mut names = HashMap::new();
    for (machine, name, host) in rows {
        let name = name.map(|name| js::trim(&name).to_string()).filter(|name| !name.is_empty()).or_else(|| short_host_name(host.as_deref()));
        if let Some(name) = name {
            names.insert(machine, name);
        }
    }
    Ok(names)
}

fn file_view(row: &PgRow, names: &HashMap<String, String>) -> sqlx::Result<ProjectVaultFileView> {
    let repo_id: String = row.try_get("repo_id")?;
    let machine = row.try_get::<Option<String>, _>("source_machine")?.filter(|machine| !machine.is_empty());
    Ok(ProjectVaultFileView {
        id: row.try_get("id")?,
        repo_name: row.try_get::<Option<String>, _>("repo_name")?.unwrap_or_else(|| repo_id.clone()),
        repo_id,
        path: row.try_get("rel_path")?,
        size: i64::from(row.try_get::<i32, _>("size")?),
        sha256: row.try_get("sha256")?,
        mode: i64::from(row.try_get::<i32, _>("mode")?),
        source_computer: machine.as_ref().and_then(|machine| names.get(machine).cloned()),
        source_machine_id: machine,
        created_at: iso(row.try_get("created_at")?),
        updated_at: iso(row.try_get("updated_at")?),
    })
}

/// A project's vault page: its files and its repositories' checkouts.
pub async fn project_vault(db: &PgPool, project_id: &str) -> sqlx::Result<ProjectVaultView> {
    let rows = sqlx::query(&format!(
        "select {FILE_COLUMNS} from project_vault_files f join repos r on r.id = f.repo_id
          where r.project_id = $1 order by r.sort_order asc, r.created_at asc, f.rel_path asc"
    ))
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let checkouts: Vec<(String, String, String)> = sqlx::query_as(
        "select s.repo_id, s.machine_id, s.path from repo_local_sources s join repos r on r.id = s.repo_id
          where r.project_id = $1 order by r.sort_order asc, r.created_at asc, s.repo_id, s.created_at asc, s.machine_id asc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let names = computer_names(db).await?;
    Ok(ProjectVaultView {
        files: rows.iter().map(|row| file_view(row, &names)).collect::<sqlx::Result<_>>()?,
        checkouts: checkouts
            .into_iter()
            .map(|(repo_id, machine_id, path)| RepositoryLocalSource { repo_id, computer_name: names.get(&machine_id).cloned(), machine_id, path })
            .collect(),
    })
}

/// The computers each repository is checked out on, for the project views.
pub async fn local_sources_by_repo(db: &PgPool, repo_ids: &[String]) -> sqlx::Result<HashMap<String, Vec<RepositoryLocalSource>>> {
    let mut out: HashMap<String, Vec<RepositoryLocalSource>> = HashMap::new();
    if repo_ids.is_empty() {
        return Ok(out);
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "select repo_id, machine_id, path from repo_local_sources where repo_id = any($1) order by created_at asc, machine_id asc",
    )
    .bind(repo_ids)
    .fetch_all(db)
    .await?;
    if rows.is_empty() {
        return Ok(out);
    }
    let names = computer_names(db).await?;
    for (repo_id, machine_id, path) in rows {
        let source = RepositoryLocalSource { repo_id: repo_id.clone(), computer_name: names.get(&machine_id).cloned(), machine_id, path };
        out.entry(repo_id).or_default().push(source);
    }
    Ok(out)
}

/// `saveLocalSource`: where a repository is checked out on one computer, replacing that computer's earlier path.
pub async fn save_local_source(conn: &mut PgConnection, repo_id: &str, checkout: &LocalCheckoutInput) -> sqlx::Result<()> {
    sqlx::query(
        "insert into repo_local_sources (repo_id, machine_id, path) values ($1,$2,$3)
         on conflict (repo_id, machine_id) do update set path = excluded.path, updated_at = now()",
    )
    .bind(repo_id)
    .bind(&checkout.machine_id)
    .bind(&checkout.path)
    .execute(conn)
    .await?;
    Ok(())
}

/// `isLocalPath`: whether `value` names a folder on some computer's disk rather than a git remote.
pub fn is_local_path(value: Option<&str>) -> bool {
    let text = js::trim(value.unwrap_or_default());
    if text.is_empty() {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("file://") || text.starts_with('/') || text == "~" || text.starts_with("~/") {
        return true;
    }
    if text == "." || text == ".." || text.starts_with("./") || text.starts_with("../") {
        return true;
    }
    let bytes = text.as_bytes();
    (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')) || text.starts_with("\\\\")
}

/// `path` as the control plane's own filesystem resolves it.
fn on_this_disk(value: &str) -> std::path::PathBuf {
    let text = js::trim(value);
    if text.to_ascii_lowercase().starts_with("file://") {
        return url::Url::parse(text).ok().and_then(|url| url.to_file_path().ok()).unwrap_or_else(|| text.into());
    }
    if text == "~" || text.starts_with("~/") {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
        return home.join(text[1..].trim_start_matches('/'));
    }
    std::env::current_dir().map(|cwd| cwd.join(text)).unwrap_or_else(|_| text.into())
}

/// `localPathRefusal`: why a local path cannot be a repository's source here, or `None` when this computer has it.
pub fn local_path_refusal(value: &str) -> Option<String> {
    if on_this_disk(value).exists() {
        return None;
    }
    Some(format!(
        "That folder is on your Mac, not on the control plane: {} does not exist on the computer Autopilot's control plane runs on, so it cannot clone it. Add the repository by its remote URL, or choose the folder in the app, which reads the remote from the checkout and never sends the path as the remote.",
        js::trim(value)
    ))
}

/// `project.repository.linkCheckout`: record (or move) where a repository is checked out on one computer.
pub async fn link_checkout(db: &PgPool, input: &ProjectRepositoryLinkCheckout) -> anyhow::Result<Result<Value, String>> {
    let repo: Option<i32> =
        sqlx::query_scalar("select 1 from repos where id = $1 and project_id = $2").bind(&input.repo_id).bind(&input.project_id).fetch_optional(db).await?;
    if repo.is_none() {
        return Ok(Err("The repository does not belong to this project".into()));
    }
    let mut tx = db.begin().await?;
    save_local_source(&mut tx, &input.repo_id, &input.local_checkout).await?;
    stream::publish_hint(&mut tx, StreamHintKind::Projects).await?;
    tx.commit().await?;
    let project = load_project_view(db, &input.project_id).await?;
    Ok(Ok(json!({ "projectId": input.project_id, "repoId": input.repo_id, "project": project })))
}

/// `localSeedFor`: the checkout of `repo_id` on the computer `runtime_id` runs on, when the app recorded one.
pub async fn local_seed_for(db: &PgPool, runtime_id: &str, repo_id: &str) -> sqlx::Result<Option<String>> {
    let path: Option<Option<String>> = sqlx::query_scalar(
        "select s.path from repo_local_sources s
           join runtimes rt on rt.machine_id = s.machine_id
          where s.repo_id = $1 and rt.id = $2",
    )
    .bind(repo_id)
    .bind(runtime_id)
    .fetch_optional(db)
    .await?;
    Ok(path.flatten().filter(|path| !path.is_empty()))
}

/// `leaseProjectFiles`: a repository's vault files as a lease carries them, each naming the project it was encrypted under.
pub async fn lease_project_files(db: &PgPool, repo_id: &str) -> sqlx::Result<Vec<Value>> {
    let rows: Vec<(String, String, String, Option<i32>, String, Value)> = sqlx::query_as(
        "select project_id, repo_id, rel_path, mode, sha256, ciphertext
           from project_vault_files where repo_id = $1 order by rel_path asc",
    )
    .bind(repo_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(.., ciphertext)| autopilot_contracts::harness_credentials::is_credential_ciphertext(ciphertext))
        .map(|(project_id, repo_id, path, mode, sha256, ciphertext)| {
            json!({ "projectId": project_id, "repoId": repo_id, "path": path, "mode": mode.unwrap_or(0o600), "sha256": sha256, "ciphertext": ciphertext })
        })
        .collect())
}

/// Every vault file's ciphertext, for the one client action that re-encrypts the vault.
pub async fn rotation_project_files(db: &PgPool) -> sqlx::Result<Vec<VaultRotationProjectFile>> {
    let rows: Vec<(String, String, String, String, Value)> =
        sqlx::query_as("select id, project_id, repo_id, rel_path, ciphertext from project_vault_files order by id").fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, project_id, repo_id, path, value)| Some(VaultRotationProjectFile { id, project_id, repo_id, path, ciphertext: stored_ciphertext(&value)? }))
        .collect())
}

async fn file_by_id(db: &PgPool, id: &str) -> sqlx::Result<Option<ProjectVaultFileView>> {
    let Some(row) = sqlx::query(&format!("select {FILE_COLUMNS} from project_vault_files f join repos r on r.id = f.repo_id where f.id = $1"))
        .bind(id)
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(file_view(&row, &computer_names(db).await?)?))
}

/// Store one encrypted file, or replace the one at that path.
pub async fn save_vault_file(db: &PgPool, input: &ProjectVaultFileSave) -> anyhow::Result<Result<ProjectVaultFileView, String>> {
    if let Some(error) = project_vault_path_error(&input.path) {
        return Ok(Err(error.into()));
    }
    if !input.ciphertext.valid() {
        return Ok(Err("A vault file must be the native app's ciphertext envelope".into()));
    }
    if input.sha256.len() != 64 || !input.sha256.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
        return Ok(Err("A vault file needs the SHA-256 of its contents as 64 lowercase hex digits".into()));
    }
    if input.size < 1 || input.size > PROJECT_VAULT_MAX_FILE_BYTES as i64 {
        return Ok(Err(format!("A vault file holds between 1 byte and {} KB", PROJECT_VAULT_MAX_FILE_BYTES / 1024)));
    }
    if !(0..=0o777).contains(&input.mode) {
        return Ok(Err("A vault file's mode must be Unix permission bits".into()));
    }
    let repo_name: Option<String> = sqlx::query_scalar("select name from repos where id = $1 and project_id = $2")
        .bind(&input.repo_id)
        .bind(&input.project_id)
        .fetch_optional(db)
        .await?;
    let Some(repo_name) = repo_name else { return Ok(Err("The repository does not belong to this project".into())) };
    if let Err(error) = vault_accepts_secrets(db).await? {
        return Ok(Err(error));
    }
    let existing: Option<String> = sqlx::query_scalar("select id from project_vault_files where repo_id = $1 and rel_path = $2")
        .bind(&input.repo_id)
        .bind(&input.path)
        .fetch_optional(db)
        .await?;
    let (files, bytes): (i32, i32) = sqlx::query_as(
        "select count(*)::int, coalesce(sum(size), 0)::int from project_vault_files where repo_id = $1 and rel_path <> $2",
    )
    .bind(&input.repo_id)
    .bind(&input.path)
    .fetch_one(db)
    .await?;
    if files as usize + 1 > PROJECT_VAULT_MAX_FILES {
        return Ok(Err(format!("A repository's vault holds at most {PROJECT_VAULT_MAX_FILES} files")));
    }
    if i64::from(bytes) + input.size > PROJECT_VAULT_MAX_TOTAL_BYTES as i64 {
        return Ok(Err(format!("A repository's vault holds at most {} MB in total", PROJECT_VAULT_MAX_TOTAL_BYTES / (1024 * 1024))));
    }
    let first = existing.is_none()
        && sqlx::query_scalar::<_, i32>("select 1 from project_vault_files f join repos r on r.id = f.repo_id where r.project_id = $1 limit 1")
            .bind(&input.project_id)
            .fetch_optional(db)
            .await?
            .is_none();
    let action = if existing.is_some() { "project_vault.file.replace" } else { "project_vault.file.save" };
    let id = existing.unwrap_or_else(|| new_id("pvf"));
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into project_vault_files
           (id, project_id, repo_id, rel_path, vault_id, ciphertext, size, sha256, mode, source_machine)
         values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
         on conflict (repo_id, rel_path) do update
           set project_id = excluded.project_id, vault_id = excluded.vault_id, ciphertext = excluded.ciphertext,
               size = excluded.size, sha256 = excluded.sha256, mode = excluded.mode,
               source_machine = excluded.source_machine, updated_at = now()",
    )
    .bind(&id)
    .bind(&input.project_id)
    .bind(&input.repo_id)
    .bind(&input.path)
    .bind(INSTALL_VAULT_ID)
    .bind(serde_json::to_value(&input.ciphertext)?)
    .bind(input.size as i32)
    .bind(&input.sha256)
    .bind(input.mode as i32)
    .bind(input.source_machine_id.as_deref().map(js::trim).filter(|machine| !machine.is_empty()))
    .execute(&mut *tx)
    .await?;
    if first {
        settings_audit::record(
            &mut *tx,
            AuditInput {
                action: "project_vault.create",
                subject_kind: "vault",
                subject_id: &input.project_id,
                subject_label: "Project vault",
                actor_id: SETTINGS_ACTOR,
                detail: json!({ "projectId": input.project_id }),
            },
        )
        .await?;
    }
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action,
            subject_kind: "vault",
            subject_id: &id,
            subject_label: &format!("{repo_name} · {}", input.path),
            actor_id: SETTINGS_ACTOR,
            detail: json!({ "projectId": input.project_id, "repoId": input.repo_id, "path": input.path }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(file_by_id(db, &id).await?.ok_or_else(|| "The vault file could not be read after saving".to_string()))
}

/// Delete one stored file.
pub async fn remove_vault_file(db: &PgPool, input: &ProjectVaultFileRemove) -> anyhow::Result<Result<(), String>> {
    let row: Option<(String, String, String)> = sqlx::query_as(
        "select f.repo_id, f.rel_path, r.name from project_vault_files f join repos r on r.id = f.repo_id
          where f.id = $1 and r.project_id = $2",
    )
    .bind(&input.file_id)
    .bind(&input.project_id)
    .fetch_optional(db)
    .await?;
    let Some((repo_id, path, repo_name)) = row else { return Ok(Err("That vault file does not belong to this project".into())) };
    let mut tx = db.begin().await?;
    sqlx::query("delete from project_vault_files where id = $1").bind(&input.file_id).execute(&mut *tx).await?;
    settings_audit::record(
        &mut *tx,
        AuditInput {
            action: "project_vault.file.remove",
            subject_kind: "vault",
            subject_id: &input.file_id,
            subject_label: &format!("{repo_name} · {path}"),
            actor_id: SETTINGS_ACTOR,
            detail: json!({ "projectId": input.project_id, "repoId": repo_id, "path": path }),
        },
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(()))
}
