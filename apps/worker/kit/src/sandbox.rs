//! macOS `sandbox-exec` fails when the worker is already sandboxed, and the harness then refuses every shell call.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::command::{self, CommandOptions};

#[derive(Debug, Clone)]
pub struct SandboxBackend {
    pub usable: bool,
    pub detail: String,
}

const CACHE_TTL: Duration = Duration::from_secs(60);

fn cache() -> &'static Mutex<Option<(Instant, SandboxBackend)>> {
    static CACHE: Mutex<Option<(Instant, SandboxBackend)>> = Mutex::new(None);
    &CACHE
}

pub fn sandbox_fallback_allowed() -> bool {
    std::env::var("AUTOPILOT_SANDBOX_FALLBACK").unwrap_or_else(|_| "auto".into()).to_lowercase() != "never"
}

pub async fn probe_sandbox_backend(force: bool) -> SandboxBackend {
    if !force {
        if let Some((at, backend)) = cache().lock().unwrap_or_else(|p| p.into_inner()).clone() {
            if at.elapsed() < CACHE_TTL {
                return backend;
            }
        }
    }
    let backend = if !cfg!(target_os = "macos") {
        // Linux hosts use namespaces/bubblewrap, which this probe cannot cover.
        SandboxBackend { usable: true, detail: format!("no probe for {}; assuming available", std::env::consts::OS) }
    } else {
        let probe = command::output(
            "/usr/bin/sandbox-exec",
            &["-p", "(version 1)(allow default)", "/usr/bin/true"],
            CommandOptions { timeout: Some(Duration::from_secs(4)), ..Default::default() },
        )
        .await;
        if probe.ok() {
            SandboxBackend { usable: true, detail: "sandbox-exec available".into() }
        } else {
            let last = probe.stderr.split('\n').rfind(|line| !line.is_empty()).unwrap_or("unknown error").to_owned();
            SandboxBackend { usable: false, detail: format!("sandbox-exec cannot start here: {last}") }
        }
    };
    *cache().lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), backend.clone()));
    backend
}

pub const FULL_ACCESS: &str = "danger-full-access";

/// The configured sandbox wins; otherwise a harness runs with full access unless the project opted into guardrails.
pub async fn sandbox_mode(ctx: &crate::AdapterContext, harness: &str, configured: Option<String>) -> Option<String> {
    if crate::openshell::openshell_enabled(ctx) {
        return Some(FULL_ACCESS.to_owned());
    }
    if configured.is_some() {
        return configured;
    }
    (!ctx.guardrails() || unconfined_fallback(ctx, harness).await).then(|| FULL_ACCESS.to_owned())
}

pub async fn unconfined_fallback(ctx: &crate::AdapterContext, harness: &str) -> bool {
    let backend = probe_sandbox_backend(false).await;
    let fallback = !backend.usable && sandbox_fallback_allowed();
    if fallback {
        ctx.progress(format!("Host cannot start a sandbox backend ({}) — running with workspace boundary only", backend.detail));
        ctx.log(&format!("{harness}: sandbox unusable, using danger-full-access ({})", backend.detail));
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_contracts::chat::ChatWorkspace;
    use autopilot_contracts::worker::AgentToolAccess;

    fn tools(approval_url: Option<&str>) -> AgentToolAccess {
        AgentToolAccess {
            planning_url: Some("http://control/api/planning/tools".into()),
            open_change_url: None,
            image_url: String::new(),
            memory_url: None,
            approval_url: approval_url.map(str::to_owned),
            token: "t".into(),
        }
    }

    #[tokio::test]
    async fn every_kind_of_run_gets_full_access_unless_its_project_opted_into_guardrails() {
        let dir = tempfile::tempdir().unwrap();
        for workspace in [ChatWorkspace::GitWorktree, ChatWorkspace::Scratch] {
            for read_only_checkout in [false, true] {
                for access in [None, Some(tools(None)), Some(tools(Some("")))] {
                    let mut ctx = crate::testing::context(dir.path());
                    ctx.workspace_kind = workspace;
                    ctx.read_only_checkout = read_only_checkout;
                    ctx.tools = access;
                    assert!(!ctx.guardrails());
                    assert_eq!(sandbox_mode(&ctx, "codex", None).await.as_deref(), Some(FULL_ACCESS));
                }
            }
        }
        let mut guarded = crate::testing::context(dir.path());
        guarded.tools = Some(tools(Some("http://control/api/agent/tools/approval")));
        assert!(guarded.guardrails());
        assert_eq!(sandbox_mode(&guarded, "codex", Some("read-only".into())).await.as_deref(), Some("read-only"), "a configured sandbox wins");
    }
}
