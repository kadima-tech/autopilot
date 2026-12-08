//! GitHub (`autopilot.github`): GitHub Issues as a tracker (`tracker`,
//! `sync`), the forge (pull requests, comparisons, git's credential, GitHub
//! Actions, deployments, the repository catalog), the install's GitHub
//! account and its OAuth device flow, the PM's repository search, the app's
//! bug reporter and its dev-build reader. Same shape as
//! every forge on purpose: the control plane calls a forge by method
//! (`NativeForge::call`), so nothing outside this module names GitHub.
//!
//! Every request goes through [`api::Http`], so the tests answer for GitHub.

pub mod account;
pub mod api;
pub mod app_releases;
pub mod bug_report;
pub mod bug_report_store;
pub mod catalog;
mod ci;
mod deployments;
pub mod forge;
pub mod oauth;
pub mod repos;
pub mod sync;
#[cfg(test)]
mod tracker_tests;
pub mod tracker;
#[cfg(test)]
mod tests;

use anyhow::Result;
use futures_util::future::BoxFuture;
use serde_json::Value;

use crate::domain::hosted_commands::Reach;
use crate::plugin_host::ToolCaller;
use crate::plugins::native::{NativeForge, NativePlugin, NativeTool, NativeTracker, WorkflowCall};

pub const GITHUB_PLUGIN_ID: &str = "autopilot.github";
/// Autopilot's own repository: where bug reports are filed and the app's builds are published.
pub const AUTOPILOT_REPOSITORY: &str = "kadima-tech/autopilot";

/// `githubWebBase`: the web host that goes with an API base (`https://github.com`, or the GitHub Enterprise host).
pub fn web_base(api_base_url: &str) -> String {
    let base = api_base_url.trim_end_matches('/');
    if base == api::GITHUB_API_URL {
        return "https://github.com".into();
    }
    base.strip_suffix("/api/v3").unwrap_or(base).to_string()
}

pub struct GitHubPlugin;

impl NativePlugin for GitHubPlugin {
    fn id(&self) -> &'static str {
        GITHUB_PLUGIN_ID
    }

    fn workflow_event<'a>(&'a self, _reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { anyhow::bail!("No handler for {} on {}", call.event, call.agent) })
    }

    fn tools(&self) -> Vec<NativeTool> {
        vec![catalog::search_tool()]
    }

    fn call_tool<'a>(&'a self, reach: &'a Reach<'a>, tool_id: &'a str, input: Value, caller: &'a ToolCaller) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            if tool_id != catalog::SEARCH_TOOL {
                anyhow::bail!("This plugin has no tool \"{tool_id}\".");
            }
            let query = catalog::search_query(&input);
            catalog::search(reach.db, &api::LiveHttp, &account::Env::process(), &caller.project_id, &query).await.map_err(|err| anyhow::anyhow!(err.message))
        })
    }

    fn agents(&self) -> Vec<(String, String)> {
        vec![("pm".into(), catalog::REPOSITORY_PM_INSTRUCTIONS.into())]
    }

    fn forges(&self) -> Vec<&'static dyn NativeForge> {
        vec![&forge::GitHubForge]
    }

    fn trackers(&self) -> Vec<&'static dyn NativeTracker> {
        vec![&tracker::GitHubTracker]
    }
}
