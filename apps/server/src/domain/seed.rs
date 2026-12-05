//! The demo project a fresh install starts with. Port of `ensureSeed`
//! (`apps/api/src/seed.ts`): a real git repository written into the data
//! directory, its project and repository rows, its mirror, and the local
//! runtime, from the contracts' `seed-project.json`. Idempotent: once any
//! project exists the database is left strictly alone.

use std::path::Path;

use anyhow::{Context, Result};
use autopilot_contracts::computers::{process_arch, process_platform};
use autopilot_contracts::database::seed_project;
use sqlx::PgPool;

use crate::domain::repo_manager::{mirror_path, Mirrors, GIT_NETWORK_TIMEOUT_MS};

async fn git(cwd: &Path, args: &[&str]) -> Result<()> {
    let output = tokio::process::Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Seed")
        .env("GIT_AUTHOR_EMAIL", "seed@localhost")
        .env("GIT_COMMITTER_NAME", "Seed")
        .env("GIT_COMMITTER_EMAIL", "seed@localhost")
        .output()
        .await
        .context("running git")?;
    anyhow::ensure!(output.status.success(), "git {}: {}", args.join(" "), String::from_utf8_lossy(&output.stderr).trim());
    Ok(())
}

/// `ensureSeed`.
pub async fn ensure_seed(db: &PgPool, data_dir: &Path) -> Result<()> {
    let existing: Option<String> = sqlx::query_scalar("select id from projects limit 1").fetch_optional(db).await?;
    if existing.is_some() {
        return Ok(());
    }
    let seed = seed_project();
    let seed_path = data_dir.join("seed").join(&seed.repo.name);
    for (relative, content) in &seed.files {
        let target = seed_path.join(relative);
        if let Some(parent) = target.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&target, content).await?;
    }
    let branch = seed.repo.default_branch.as_str();
    if git(&seed_path, &["init", "-b", branch]).await.is_err() {
        git(&seed_path, &["init"]).await?;
        git(&seed_path, &["checkout", "-b", branch]).await?;
    }
    git(&seed_path, &["add", "-A"]).await?;
    git(&seed_path, &["commit", "-m", &seed.repo.commit_message]).await?;

    let source = seed_path.to_string_lossy().into_owned();
    let mirror = mirror_path(data_dir, &seed.repo.id).to_string_lossy().into_owned();
    sqlx::query("insert into projects (id, name, slug) values ($1,$2,$3)")
        .bind(&seed.project.id)
        .bind(&seed.project.name)
        .bind(&seed.project.slug)
        .execute(db)
        .await?;
    sqlx::query("insert into repos (id, project_id, name, mirror_path, remote_url, default_branch) values ($1,$2,$3,$4,$5,$6)")
        .bind(&seed.repo.id)
        .bind(&seed.project.id)
        .bind(&seed.repo.name)
        .bind(&mirror)
        .bind(&source)
        .bind(branch)
        .execute(db)
        .await?;
    // A local path needs no forge credential, so no hub.
    let mirrors = Mirrors { db, data_dir, hub: None, network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
    mirrors.ensure_mirror(&seed.repo.id, Some(&source)).await.map_err(|err| anyhow::anyhow!(err.message()))?;
    sqlx::query(
        "insert into runtimes (id, name, host, os, arch, capabilities, status, token)
         values ($1,$2,$3,$4,$5,$6::jsonb,'offline',$7)",
    )
    .bind(&seed.runtime.id)
    .bind(&seed.runtime.name)
    .bind(&seed.runtime.host)
    .bind(process_platform(std::env::consts::OS))
    .bind(process_arch())
    .bind(&seed.runtime.capabilities)
    .bind(&seed.runtime.token)
    .execute(db)
    .await?;
    println!("[seed] project={} repo={} runtime={}", seed.project.id, seed_path.display(), seed.runtime.id);
    Ok(())
}
