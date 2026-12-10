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

/// `AUTOPILOT_SANDBOX_FALLBACK=never` keeps the strict behaviour.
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
        // The most permissive profile: if even this cannot apply, none can.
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

pub async fn unconfined_fallback(ctx: &crate::AdapterContext, harness: &str) -> bool {
    let backend = probe_sandbox_backend(false).await;
    let fallback = !backend.usable && sandbox_fallback_allowed();
    if fallback {
        ctx.progress(format!("Host cannot start a sandbox backend ({}) — running with workspace boundary only", backend.detail));
        ctx.log(&format!("{harness}: sandbox unusable, using danger-full-access ({})", backend.detail));
    }
    fallback
}
