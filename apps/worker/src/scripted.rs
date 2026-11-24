//! The deterministic adapter: the platform's own test double, not a harness.
//!
//! It does real work in a real worktree — writes files, runs the project's
//! test suite, commits — which is enough to prove the platform side (leases,
//! worktrees, the event stream, projection, diff) end to end without an LLM.

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::bail;
use autopilot_worker_kit::command::{self, CommandOptions};
use autopilot_worker_kit::git::{emit_head_numstat, git};
use autopilot_worker_kit::{AdapterContext, AdapterResult};
use regex::Regex;
use serde_json::json;

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn slugify(input: &str) -> String {
    let mut slug = String::new();
    for ch in input.to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(40).collect();
    if slug.is_empty() {
        "task".into()
    } else {
        slug
    }
}

fn camel_case(input: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for ch in input.chars() {
        if ch == '-' {
            upper = true;
        } else if upper {
            out.extend(ch.to_uppercase());
            upper = false;
        } else {
            out.push(ch);
        }
    }
    out
}

fn line_count(text: &str) -> usize {
    text.split('\n').count()
}

pub async fn run(ctx: &AdapterContext) -> anyhow::Result<AdapterResult> {
    let worktree = &ctx.worktree;
    let title = ctx.task.title.clone();
    let objective = if ctx.task.objective.trim().is_empty() { title.clone() } else { ctx.task.objective.trim().to_owned() };
    let slug = slugify(&title);
    let fn_name = camel_case(&slug);
    let total = 5;
    let mut step = 0;
    let mut progress = |message: &str| -> anyhow::Result<()> {
        if ctx.cancelled() {
            bail!("cancelled by user");
        }
        step += 1;
        ctx.step(message, step, total);
        Ok(())
    };

    pause(200).await;
    progress("Inspecting repository")?;
    let tracked = git(worktree, &["ls-files"]).await.unwrap_or_default();
    let files: Vec<&str> = tracked.split('\n').filter(|f| !f.is_empty()).collect();
    ctx.emit("tool.call", json!({ "name": "repo.tree", "args": { "path": "." }, "ok": true, "output": files.iter().take(40).copied().collect::<Vec<_>>().join("\n") }));
    ctx.emit(
        "agent.thinking",
        json!({ "text": format!("The repository has {} tracked files. I should inspect the existing layout before deciding what to change.", files.len()) }),
    );
    ctx.emit("agent.message", json!({ "text": format!("Working in `{}`. The repository has {} tracked files. Objective: {objective}", ctx.branch, files.len()) }));

    pause(400).await;
    progress("Planning the change")?;
    static RESEARCH: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)research|investigate|explore|analyse|analyze").unwrap());
    let is_research = RESEARCH.is_match(&format!("{title} {objective}"));
    ctx.emit(
        "agent.thinking",
        json!({ "text": if is_research {
            "This is a research task, so the deliverable is a summary rather than code changes."
        } else {
            "I'll add the smallest implementation that covers the objective, with a focused test to prove it."
        } }),
    );
    let plan = if is_research {
        "1. Survey the repository\n2. Summarise findings\n3. Record follow-up work".to_owned()
    } else {
        format!("1. Survey the repository\n2. Add `src/features/{slug}.js`\n3. Add `test/{slug}.test.js`\n4. Run the test suite\n5. Commit")
    };
    let note = [
        format!("# {title}"),
        String::new(),
        format!("**Objective:** {objective}"),
        format!("**Branch:** `{}`", ctx.branch),
        "**Adapter:** scripted (deterministic)".into(),
        String::new(),
        "## Plan".into(),
        plan,
        String::new(),
    ]
    .join("\n");
    let note_path = format!("docs/agent-notes/{slug}.md");
    tokio::fs::create_dir_all(worktree.join("docs/agent-notes")).await?;
    tokio::fs::write(worktree.join(&note_path), &note).await?;
    ctx.emit("file.changed", json!({ "path": note_path, "additions": line_count(&note), "deletions": 0 }));

    pause(500).await;
    progress("Writing the change")?;
    if !is_research {
        let module = format!(
            "// {title}\n//\n// Added by an agent run to exercise the execution pipeline.\n\nexport function {fn_name}(value) {{\n  if (typeof value !== \"string\") return value;\n  return value.trim();\n}}\n"
        );
        let test = format!(
            "import test from \"node:test\";\nimport assert from \"node:assert/strict\";\nimport {{ {fn_name} }} from \"../src/features/{slug}.js\";\n\ntest(\"{title} trims strings\", () => {{\n  assert.equal({fn_name}(\"  padded  \"), \"padded\");\n}});\n\ntest(\"{title} passes non-strings through\", () => {{\n  assert.equal({fn_name}(42), 42);\n}});\n"
        );
        let module_path = format!("src/features/{slug}.js");
        let test_path = format!("test/{slug}.test.js");
        tokio::fs::create_dir_all(worktree.join("src/features")).await?;
        tokio::fs::write(worktree.join(&module_path), &module).await?;
        // Not every repository has a test/ directory.
        tokio::fs::create_dir_all(worktree.join("test")).await?;
        tokio::fs::write(worktree.join(&test_path), &test).await?;
        ctx.emit("tool.call", json!({ "name": "file.write", "args": { "path": module_path }, "ok": true, "output": "" }));
        ctx.emit("file.changed", json!({ "path": module_path, "additions": line_count(&module), "deletions": 0 }));
        ctx.emit("file.changed", json!({ "path": test_path, "additions": line_count(&test), "deletions": 0 }));
    }

    pause(300).await;
    progress("Running the test suite")?;
    let tests = command::output("node", &["--test", "--test-reporter=tap"], CommandOptions { cwd: Some(worktree), ..Default::default() }).await;
    let failed = !tests.ok();
    let output = if failed { format!("{}\n{}", tests.stdout, tests.stderr) } else { tests.stdout.clone() };
    static TAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(ok|not ok)\s+\d+\s+-\s+(.*)$").unwrap());
    let mut reported = false;
    for line in output.split('\n') {
        if let Some(caps) = TAP.captures(line.trim()) {
            reported |= &caps[1] == "ok";
            ctx.emit("test.result", json!({ "name": caps[2].trim(), "status": if &caps[1] == "ok" { "passed" } else { "failed" }, "detail": "" }));
        }
    }
    if !failed && !reported {
        ctx.emit("test.result", json!({ "name": "node --test", "status": "passed", "detail": "" }));
    }
    let tail = |n: usize| {
        let lines: Vec<&str> = output.split('\n').collect();
        lines[lines.len().saturating_sub(n)..].join("\n")
    };
    ctx.emit("tool.call", json!({ "name": "node --test", "args": { "reporter": "tap" }, "ok": !failed, "output": tail(25) }));

    pause(250).await;
    progress("Committing")?;
    let message = if failed { format!("WIP: {title}") } else { title.clone() };
    // Attachments and the pinned design live under `.autopilot/` and are
    // input, not agent work. Naming it in an `add` pathspec fails once the
    // design handoff has ignored it, so stage everything and unstage it.
    git(worktree, &["add", "-A"]).await?;
    git(worktree, &["reset", "-q", "--", ".autopilot"]).await?;
    if git(worktree, &["status", "--porcelain", "--", ".", ":(exclude).autopilot"]).await?.is_empty() {
        bail!("agent produced no changes");
    }
    git(worktree, &["commit", "-m", &message]).await?;
    let sha = git(worktree, &["rev-parse", "HEAD"]).await?;
    let changed = emit_head_numstat(ctx).await?;
    ctx.emit("git.commit", json!({ "sha": sha, "subject": message, "branch": ctx.branch }));
    if failed {
        bail!("test suite failed:\n{}", tail(15));
    }

    // The scripted double demonstrates the same pull-request tool a harness
    // gets. Failing to record the copy is not a run failure.
    if let Some((url, token)) = ctx.tools.as_ref().and_then(|tools| Some((tools.open_change_url.clone()?, tools.token.clone()))) {
        let body = json!({ "title": title, "body": format!("## {title}\n\n{objective}\n\nDeterministic scripted run on `{}`.", ctx.branch) });
        match autopilot_worker_kit::http::client().post(&url).bearer_auth(token).json(&body).send().await {
            Ok(response) if response.status().is_success() => ctx.progress("Recorded pull request title and description"),
            outcome => {
                let detail = outcome.map(|r| format!("HTTP {}", r.status().as_u16())).unwrap_or_else(|_| "control plane unreachable".into());
                ctx.emit("agent.message", json!({ "text": format!("Could not record pull request details ({detail}); the platform will use its defaults.") }));
            }
        }
    }
    Ok(AdapterResult { summary: format!("Changed {changed} files on `{}` and committed {}.", ctx.branch, &sha[..sha.len().min(7)]), reply: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_become_slugs_and_function_names() {
        assert_eq!(slugify("Add a Login Page!"), "add-a-login-page");
        assert_eq!(slugify("???"), "task");
        assert_eq!(camel_case("add-a-login-page"), "addALoginPage");
    }
}
