//! The plugin host: this server starts the plugins' server halves as
//! processes, decides which are in effect, publishes what they provide and
//! calls them. Port of `PluginRuntime` (`apps/plugin-host/src/plugins/runtime.ts`);
//! "The plugin host" in docs/server.md is the design.
//!
//! Two kinds of process, one protocol (`process`):
//!
//! - **The built-in host**: one Node process running
//!   `apps/plugin-host/src/plugins/host-process.ts`, where every built-in (trusted)
//!   plugin's `setup` runs with the trusted host, as it did in the API.
//! - **One process per installed plugin**: `plugin-process.mjs` under Node's
//!   permission model with an empty environment, exactly as
//!   `isolated.ts` started it. Its storage requests are answered here.

pub mod integrations;
pub mod process;
pub mod routes;
pub mod source;
pub mod storage;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use anyhow::Result;
use autopilot_contracts::commands::CommandInput;
use autopilot_contracts::git_access::{seal_forge_git_access, split_git_config_env};
use autopilot_contracts::harnesses::{harness_definitions_problem, HarnessDefinition};
use autopilot_contracts::views::ForgeInEffect;
use indexmap::IndexMap;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::tools::ToolRole;
use autopilot_contracts::workspace::{
    active_plugins, manifest_problem, unapproved_permissions, InstalledPlugin, PluginManifest, PluginServer, PERMISSION_AGENTS_EXTEND,
    PERMISSION_WORKER_EXECUTE,
};
use futures_util::future::{join_all, FutureExt};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::sync::OnceCell;

use self::process::{CallError, Launch, PluginProcess, Serve};
use self::source::normalize;
use crate::config::Config;
use crate::domain::commands::{done, refused};
use crate::domain::providers::{provider_for_remote, LOCAL_PROVIDER};
use crate::domain::tools::{register_plugin_tools, PluginLeaseTool, PluginToolEntry};
use crate::domain::workspace;
use crate::plugins::builtin_server_plugins;

const SETUP_TIMEOUT: Duration = Duration::from_secs(15);
const CALL_TIMEOUT: Duration = Duration::from_secs(60);
/// The built-in host loads every built-in plugin through tsx before it answers.
const HOST_START_TIMEOUT: Duration = Duration::from_secs(120);
const DETECT_CACHE: Duration = Duration::from_secs(15);
const AGENT_INSTRUCTIONS_MAX: usize = 4000;
const PERMISSION_TASKS_WRITE: &str = "tasks:write";

/// The `plugin_runtime` row holding what each installed plugin in effect
/// registered, which the TypeScript API's copy reads instead of starting the
/// plugin a second time (`HostedPlugin`, `apps/plugin-host/src/plugins/hosted.ts`).
const INSTALLED_ROW: &str = "installed";

/// The built-in plugin host and an installed plugin's process, under the checkout.
pub const HOST_ENTRY: &str = "apps/plugin-host/src/plugins/host-process.ts";
pub const PROCESS_ENTRY: &str = "apps/plugin-host/src/plugins/plugin-process.mjs";

/// The commands the plugin host runs.
pub const COMMANDS: &[&str] = &[
    "plugin.install",
    "plugin.enable",
    "plugin.disable",
    "plugin.uninstall",
    "project.integration.save",
    "project.integration.delete",
    "project.integration.sync",
];

/// What only the built-in host can pass a tracker method: the database first,
/// and a `notify` callback on its last (options) argument, whose calls the
/// answer reports as `{ result, notified }`.
#[derive(Default, Clone, Copy)]
pub struct TrackerCall {
    pub db: bool,
    pub notify: bool,
}

/// The tracker whose settings and claim apply to a ticket, as the built-in host names it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskTracker {
    pub provider: String,
    pub label: String,
    pub ticket_noun: String,
}

/// A forge as the built-in host describes it, without calling it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Forge {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub remote_hosts_containing: Vec<String>,
    /// Its repository catalog lists the owners a repository can be created under.
    #[serde(default)]
    pub owners: bool,
    /// It has a repository catalog (`repositories`), so it can create a repository.
    #[serde(default)]
    pub repositories: bool,
    /// Whether it reports CI (`RepoProvider.ci`), and under what name.
    #[serde(default)]
    pub ci: bool,
    #[serde(default)]
    pub ci_label: Option<String>,
    /// Whether its CI names a repository's default target (`ci.defaultTarget`).
    #[serde(default)]
    pub ci_default_target: bool,
    /// What it calls a change request ("merge request"); "pull request" when unset.
    #[serde(default)]
    pub change_noun: Option<String>,
    /// Whether it reads deployments, releases and tags (`RepoProvider.deployments`).
    #[serde(default)]
    pub deployments: bool,
    /// The state a merged change request reads as (`mergedState`): GitHub's is `closed`.
    #[serde(default)]
    pub merged_state: Option<String>,
}

/// What one plugin's `setup` registered, as its process reported it.
#[derive(Debug, Default, Deserialize, serde::Serialize)]
#[serde(default)]
struct Setup {
    tools: Vec<Value>,
    trackers: Vec<Value>,
    forges: Vec<Value>,
    harnesses: Vec<Value>,
    agents: Vec<Value>,
    workflow: Vec<Value>,
    turns: Vec<Value>,
}

/// One `(container, event)` a plugin's `setup` subscribed a handler to.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(default)]
struct WorkflowBinding {
    agent: String,
    event: String,
}

fn bindings(workflow: &[Value]) -> Vec<WorkflowBinding> {
    workflow.iter().filter_map(|binding| serde_json::from_value(binding.clone()).ok()).collect()
}

/// A repository's provider: a forge plugin, or the platform's local mirror, which has no change requests and no CI.
#[derive(Debug, Clone)]
pub enum Provider {
    Local,
    Forge(Forge),
}

impl Provider {
    pub fn id(&self) -> &str {
        match self {
            Provider::Local => LOCAL_PROVIDER,
            Provider::Forge(forge) => &forge.id,
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Provider::Local => "Local mirror",
            Provider::Forge(forge) => &forge.label,
        }
    }

    /// The forge, when it reports CI.
    pub fn ci(&self) -> Option<&Forge> {
        match self {
            Provider::Forge(forge) if forge.ci => Some(forge),
            _ => None,
        }
    }
}

/// Which process answers a plugin tool: the built-in host by key, or an installed plugin's own process by its id there.
#[derive(Clone)]
enum ToolOwner {
    Builtin,
    /// A native built-in plugin's tool: the plugin and its own id for it.
    Native { plugin_id: String, tool_id: String },
    Isolated { plugin_id: String, tool_id: String },
}

/// What a reload kept from one plugin.
#[derive(Default)]
struct Provided {
    tools: Vec<PluginToolEntry>,
    /// The keys of its tools that say whether a project can use them (`available`).
    checks_availability: Vec<String>,
    /// What it adds to agents' instructions: (role, instructions).
    agents: Vec<(String, String)>,
    owners: Vec<(String, ToolOwner)>,
    /// An installed plugin's registrations as its `setup` reported them, for the TypeScript API's copy.
    registrations: Option<Value>,
    trackers: Vec<(String, String)>,
    /// An installed plugin's trackers: the registry key and the plugin's own id for it.
    isolated_trackers: Vec<(String, String, String)>,
    forges: Vec<Forge>,
    harnesses: Vec<HarnessDefinition>,
    workflow: Vec<WorkflowBinding>,
    /// The node containers whose turn results it handles (`turns.handle`).
    turns: Vec<String>,
    /// An installed harness plugin's worker half (`WorkerPluginPackage`), for approved workers to load.
    worker: Option<Value>,
}

fn turn_agents(turns: &[Value]) -> Vec<String> {
    turns.iter().filter_map(|turn| turn.get("agent").and_then(Value::as_str)).map(str::to_string).collect()
}

struct Isolated {
    version: String,
    dir: PathBuf,
    entry: String,
    /// The hosts a WebAssembly plugin may reach (`server.network`); empty for a Node one.
    network: Vec<String>,
    process: PluginProcess,
}

#[derive(Default)]
struct InEffect {
    forges: Vec<Forge>,
    tools: HashMap<String, ToolOwner>,
    /// The plugin tools in effect (`pluginTools`), one per key.
    lease_tools: Vec<PluginToolEntry>,
    checks_availability: HashSet<String>,
    /// `agentExtensions`, in plugin order.
    agents: Vec<(String, String)>,
    /// Installed plugins' trackers by registry key: (plugin id, tracker id).
    isolated_trackers: HashMap<String, (String, String)>,
    /// Every tracker in effect, by provider, in registration order.
    trackers: Vec<String>,
    /// The workflow handlers in effect: (plugin id, built in, binding), in reload order.
    workflow: Vec<(String, bool, WorkflowBinding)>,
    /// The node turn handlers in effect: (container, plugin id, built in); the first registered wins.
    turns: Vec<(String, String, bool)>,
}

pub struct PluginHost {
    db: PgPool,
    data_dir: PathBuf,
    node: PathBuf,
    plugin_runner: PathBuf,
    repo_root: PathBuf,
    trusted: PluginProcess,
    isolated: tokio::sync::Mutex<HashMap<String, Arc<Isolated>>>,
    in_effect: std::sync::RwLock<InEffect>,
    reloading: tokio::sync::Mutex<()>,
    detected: std::sync::Mutex<Option<(Instant, Value)>>,
    permission_flag: OnceCell<Option<String>>,
    served: std::sync::RwLock<routes::Served>,
    /// The worker hub, when this server holds the sockets; set once at start.
    hub: std::sync::OnceLock<Arc<crate::domain::worker_hub::WorkerHub>>,
}

/// Who a plugin tool call is for, as the tool's handler reads it (`ToolCaller`).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCaller {
    pub project_id: String,
    pub role: String,
    pub workstream_id: Option<String>,
    pub conversation_id: Option<String>,
}

fn message_of(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl PluginHost {
    pub fn new(config: &Config, db: PgPool, database_url: &str) -> Arc<PluginHost> {
        let node = config.node.clone();
        let plugin_runner = config.plugin_runner.clone();
        let repo_root = config.repo_root.clone();
        let data_dir = config.data_dir.clone();
        let config = config.clone();
        let database_url = database_url.to_string();
        Arc::new_cyclic(|host: &Weak<PluginHost>| {
            let command = move || {
                let mut command = crate::node::typescript_command(&config, HOST_ENTRY)
                    .ok_or_else(|| "the plugin host needs its checkout".to_string())?;
                command
                    .env("DATABASE_URL", &database_url)
                    .env("DATA_DIR", config.data_dir.display().to_string())
                    .env("AUTOPILOT_API_URL", &config.public_url)
                    .env("AUTOPILOT_SERVER_URL", config.local_url())
                    .process_group(0);
                Ok(command)
            };
            let weak = host.clone();
            let serve: Serve = Arc::new(move |method, params| {
                let weak = weak.clone();
                async move {
                    let host = weak.upgrade().ok_or("The control plane is stopping")?;
                    PluginHost::serve_trusted(&host, &method, &params).await
                }
                .boxed()
            });
            PluginHost {
                db,
                data_dir,
                node: on_path(&node),
                plugin_runner,
                repo_root,
                trusted: PluginProcess::new(
                    Launch { name: "host".into(), command: Box::new(command), inherit_output: true, announces_ready: true },
                    serve,
                ),
                isolated: Default::default(),
                in_effect: Default::default(),
                reloading: Default::default(),
                detected: Default::default(),
                permission_flag: OnceCell::new(),
                served: Default::default(),
                hub: Default::default(),
            }
        })
    }

    /// Hand over the worker hub (or none), before any plugin handler calls back.
    pub fn attach_hub(&self, hub: Arc<crate::domain::worker_hub::WorkerHub>) {
        let _ = self.hub.set(hub);
    }

    /// What a native plugin's handler reaches: this server's database, data
    /// folder, plugin host and worker hub, as a route handler does.
    pub fn reach(&self) -> crate::domain::hosted_commands::Reach<'_> {
        crate::domain::hosted_commands::Reach { db: &self.db, data_dir: &self.data_dir, host: self, hub: self.hub.get().map(Arc::as_ref) }
    }

    /// The worker hub, owned, for work that outlives one call (a screen still rendering).
    pub fn worker_hub(&self) -> Option<Arc<crate::domain::worker_hub::WorkerHub>> {
        self.hub.get().cloned()
    }

    fn core(self: &Arc<Self>) -> crate::domain::hosted_commands::Core {
        crate::domain::hosted_commands::Core {
            db: self.db.clone(),
            data_dir: self.data_dir.clone(),
            host: self.clone(),
            hub: self.hub.get().cloned(),
        }
    }

    /// What the built-in host may ask of this server.
    async fn serve_trusted(self: &Arc<Self>, method: &str, params: &Value) -> Result<Value, String> {
        match method {
            // A plugin handler emitting an event: delivered here, where the built-in containers' handlers run.
            "workflow.deliver" => {
                let event = crate::domain::workflow_dispatch::WorkflowEvent::from_value(params);
                let core = self.core();
                let delivered = crate::domain::workflow_dispatch::deliver_workflow_event(&core.reach(), None, &event).await.map_err(|err| format!("{err:#}"))?;
                Ok(delivered.to_value())
            }
            "tracker.list" => {
                let key = params.get("key").and_then(Value::as_str).unwrap_or_default();
                let owner = self.in_effect.read().unwrap_or_else(|p| p.into_inner()).isolated_trackers.get(key).cloned();
                let (plugin_id, tracker_id) = owner.ok_or_else(|| format!("No installed plugin provides the tracker \"{key}\""))?;
                let params = json!({ "id": tracker_id, "projectId": params["projectId"], "config": params.get("config").cloned().unwrap_or(json!({})) });
                self.isolated_request(&plugin_id, "tracker.list", params).await
            }
            other => Err(format!("The plugin host cannot call \"{other}\"")),
        }
    }

    /// A request to an installed plugin's process. One whose process died is
    /// started again (its `setup` first) rather than staying dead until someone toggles it.
    async fn isolated_request(&self, plugin_id: &str, method: &str, params: Value) -> Result<Value, String> {
        let plugin = self.isolated.lock().await.get(plugin_id).cloned().ok_or("The plugin is not running")?;
        if !plugin.process.running().await {
            self.isolated_setup(&plugin).await.map_err(message_of)?;
        }
        plugin.process.request(method, params, CALL_TIMEOUT).await.map_err(message_of)
    }

    /// Whether a plugin in effect provides the tool (`pluginTool`).
    pub fn has_tool(&self, key: &str) -> bool {
        self.in_effect.read().unwrap_or_else(|p| p.into_inner()).tools.contains_key(key)
    }

    /// Call a plugin's tool (`PluginRuntime.callTool`). The caller has already been checked against the lease's grants.
    pub async fn call_tool(&self, key: &str, input: Value, caller: &ToolCaller) -> Result<Value, String> {
        let owner = self.in_effect.read().unwrap_or_else(|p| p.into_inner()).tools.get(key).cloned();
        let context = serde_json::to_value(caller).map_err(message_of)?;
        match owner.ok_or("This tool's plugin is not running.")? {
            ToolOwner::Builtin => self
                .trusted_call("tool", json!({ "key": key, "input": input, "context": context }))
                .await
                .map_err(message_of),
            ToolOwner::Isolated { plugin_id, tool_id } => {
                self.isolated_request(&plugin_id, "tool", json!({ "id": tool_id, "input": input, "context": context })).await
            }
            ToolOwner::Native { plugin_id, tool_id } => {
                let native = crate::plugins::native::native_plugin(&plugin_id).ok_or("This tool's plugin is not running.")?;
                native.call_tool(&self.reach(), &tool_id, input, caller).await.map_err(|error| error.to_string())
            }
        }
    }

    /// `--permission` from Node 23.5, `--experimental-permission` before; none means no isolation.
    async fn permission_flag(&self) -> Option<String> {
        self.permission_flag
            .get_or_init(|| async {
                let probe = "const f=process.allowedNodeEnvironmentFlags;process.stdout.write(f.has('--permission')?'--permission':f.has('--experimental-permission')?'--experimental-permission':'')";
                let output = tokio::process::Command::new(&self.node).arg("-e").arg(probe).output().await.ok()?;
                Some(String::from_utf8_lossy(&output.stdout).trim().to_string()).filter(|flag| !flag.is_empty())
            })
            .await
            .clone()
    }

    fn process_entry(&self) -> PathBuf {
        let entry = self.repo_root.join(PROCESS_ENTRY);
        std::fs::canonicalize(&entry).unwrap_or(entry)
    }

    /// The process an installed plugin runs in, reused while it still describes the installed version.
    async fn isolated_for(&self, manifest: &PluginManifest) -> Result<Arc<Isolated>, String> {
        let server = manifest.server.as_ref();
        let dir = source::plugin_dir(&self.data_dir, &manifest.id, &manifest.source);
        let (Some(dir), Some(entry)) = (dir, server.and_then(|server| server.entry.clone())) else {
            return Err("Its source cannot be run by this Autopilot".into());
        };
        let mut isolated = self.isolated.lock().await;
        if let Some(existing) = isolated.get(&manifest.id) {
            let network = server.map(|server| server.network.as_slice()).unwrap_or_default();
            if existing.version == manifest.version && existing.dir == dir && existing.entry == entry && existing.network == network {
                return Ok(existing.clone());
            }
            existing.process.stop().await;
        }
        let wasm = server.is_some_and(PluginServer::is_wasm);
        let flag = if wasm { None } else { self.permission_flag().await };
        let (node, runner, process_entry, db, plugin_id) = (self.node.clone(), self.plugin_runner.clone(), self.process_entry(), self.db.clone(), manifest.id.clone());
        let folder = dir.clone();
        let command = move || {
            if wasm {
                // The sandbox is the runner's: it reads only the component setup names, and starts with nothing of ours.
                let real = std::fs::canonicalize(&folder).map_err(|err| format!("ENOENT: no such file or directory, realpath '{}' ({err})", folder.display()))?;
                // The folder is only a label, so `ps` shows which plugin a runner runs.
                let mut command = tokio::process::Command::new(&runner);
                command.arg(&real).current_dir(&real).env_clear();
                return Ok(command);
            }
            let flag = flag.clone().ok_or("This Node version cannot isolate plugins (it has no permission model)")?;
            let real = std::fs::canonicalize(&folder).map_err(|err| format!("ENOENT: no such file or directory, realpath '{}' ({err})", folder.display()))?;
            let mut command = tokio::process::Command::new(&node);
            command
                .arg(flag)
                .arg(format!("--allow-fs-read={}", process_entry.display()))
                .arg(format!("--allow-fs-read={}{}*", real.display(), std::path::MAIN_SEPARATOR))
                .arg(&process_entry)
                .current_dir(&real)
                .env_clear();
            Ok(command)
        };
        let serve: Serve = Arc::new(move |method, params| {
            let (db, plugin_id) = (db.clone(), plugin_id.clone());
            async move {
                if method == "turns.enqueue" {
                    let agent = params.get("agent").and_then(Value::as_str).unwrap_or_default();
                    if !agent.starts_with(&format!("{plugin_id}/")) {
                        return Err("A plugin can only queue a turn for its own node.".to_string());
                    }
                    return crate::domain::node_turns::enqueue_node_turn(&db, &params).await;
                }
                storage::serve(&db, &plugin_id, &method, &params).await
            }
            .boxed()
        });
        let plugin = Arc::new(Isolated {
            version: manifest.version.clone(),
            dir,
            entry,
            network: server.map(|server| server.network.clone()).unwrap_or_default(),
            process: PluginProcess::new(
                Launch { name: manifest.id.clone(), command: Box::new(command), inherit_output: false, announces_ready: false },
                serve,
            ),
        });
        isolated.insert(manifest.id.clone(), plugin.clone());
        Ok(plugin)
    }

    /// Start an installed plugin's process (again) and run its `setup`.
    async fn isolated_setup(&self, plugin: &Isolated) -> Result<Setup, CallError> {
        plugin.process.stop().await;
        let real = std::fs::canonicalize(&plugin.dir).map_err(|err| CallError::new(err.to_string()))?;
        let entry = normalize(&real.join(&plugin.entry));
        if entry != real && !entry.starts_with(&real) {
            return Err(CallError::new("The plugin's entry module is outside its folder"));
        }
        let id = plugin.process.name().to_string();
        let answer = plugin
            .process
            .request("setup", json!({ "entry": entry.display().to_string(), "plugin": { "id": id, "version": plugin.version }, "network": plugin.network }), SETUP_TIMEOUT)
            .await?;
        serde_json::from_value(answer).map_err(|err| CallError::new(err.to_string()))
    }

    /// `setupIsolated`: an installed plugin's registrations, checked against what its manifest asks for.
    async fn setup_isolated(&self, manifest: &PluginManifest) -> Result<Provided, String> {
        let plugin = self.isolated_for(manifest).await?;
        let setup = self.isolated_setup(&plugin).await.map_err(message_of)?;
        let asks = |permission: &str| manifest.permissions.iter().any(|asked| asked == permission);
        if !setup.agents.is_empty() && !asks(PERMISSION_AGENTS_EXTEND) {
            return Err(format!(
                "It adds to an agent's instructions but its manifest does not ask for the \"{PERMISSION_AGENTS_EXTEND}\" permission"
            ));
        }
        for agent in &setup.agents {
            agent_extension(agent)?;
        }
        let harnesses = setup.harnesses.iter().map(plugin_harness).collect::<Result<Vec<_>, _>>()?;
        if !harnesses.is_empty() && (manifest.worker.is_none() || !asks(PERMISSION_WORKER_EXECUTE)) {
            return Err(format!(
                "It provides a harness but its manifest has no worker code approved with \"{PERMISSION_WORKER_EXECUTE}\""
            ));
        }
        let worker = match manifest.worker.as_ref().filter(|_| !harnesses.is_empty()) {
            Some(worker) => {
                let dir = plugin.dir.clone();
                // A WebAssembly server half's component never runs on a worker.
                let skip = manifest.server.as_ref().filter(|server| server.is_wasm()).and_then(|server| server.entry.clone());
                let files = tokio::task::spawn_blocking(move || source::read_plugin_files(&dir, skip.as_deref())).await.map_err(message_of)??;
                Some(json!({ "id": manifest.id, "version": manifest.version, "entry": worker.entry, "files": files }))
            }
            None => None,
        };
        if !setup.trackers.is_empty() && !asks(PERMISSION_TASKS_WRITE) {
            return Err(format!("It provides a tracker but its manifest does not ask for the \"{PERMISSION_TASKS_WRITE}\" permission"));
        }
        let tools: Vec<PluginToolEntry> = setup.tools.iter().map(|tool| tool_entry(&manifest.id, tool)).collect();
        let owners = setup
            .tools
            .iter()
            .zip(&tools)
            .map(|(tool, entry)| {
                let tool_id = tool.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                (entry.key.clone(), ToolOwner::Isolated { plugin_id: manifest.id.clone(), tool_id })
            })
            .collect();
        let isolated_trackers = setup
            .trackers
            .iter()
            .map(|tracker| {
                let id = tracker.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                let label = tracker.get("label").and_then(Value::as_str).unwrap_or(&id).to_string();
                (format!("{}.{id}", manifest.id), label, id)
            })
            .collect::<Vec<_>>();
        let workflow = bindings(&setup.workflow);
        let turns = turn_agents(&setup.turns);
        let agents: Vec<(String, String)> = setup.agents.iter().map(agent_pair).collect();
        let registrations = Some(serde_json::to_value(Setup { forges: Vec::new(), ..setup }).map_err(message_of)?);
        Ok(Provided {
            tools,
            checks_availability: Vec::new(),
            agents,
            owners,
            registrations,
            trackers: isolated_trackers.iter().map(|(key, label, _)| (key.clone(), label.clone())).collect(),
            isolated_trackers,
            forges: Vec::new(),
            harnesses,
            workflow,
            turns,
            worker,
        })
    }

    /// A built-in plugin's registrations: a native one's from this server, any
    /// other's from the built-in host.
    async fn setup_builtin(&self, manifest: &PluginManifest) -> Result<Provided, String> {
        let harnesses = builtin_server_plugins()
            .iter()
            .find(|plugin| plugin.manifest.id == manifest.id)
            .map(|plugin| plugin.harnesses.clone())
            .unwrap_or_default();
        if manifest.server.as_ref().is_some_and(PluginServer::is_native) {
            let native = crate::plugins::native::native_plugin(&manifest.id);
            let workflow = native
                .map(|plugin| plugin.workflow().into_iter().map(|binding| WorkflowBinding { agent: binding.agent, event: binding.event.to_string() }).collect())
                .unwrap_or_default();
            let turns = native.map(|plugin| plugin.turns()).unwrap_or_default();
            let declared = native.map(|plugin| plugin.tools()).unwrap_or_default();
            let tools: Vec<PluginToolEntry> = declared
                .iter()
                .map(|tool| PluginToolEntry {
                    key: crate::plugins::native::tool_key(&manifest.id, tool.id),
                    plugin_id: manifest.id.clone(),
                    name: tool.name.to_string(),
                    description: json!(tool.description),
                    usage: json!(tool.usage),
                    permission: json!(tool.permission),
                    parameters: tool.parameters.clone(),
                    roles: tool.roles.iter().map(|role| role.to_string()).collect(),
                })
                .collect();
            let agents = native.map(|plugin| plugin.agents()).unwrap_or_default();
            for (role, instructions) in &agents {
                agent_extension(&json!({ "role": role, "instructions": instructions }))?;
            }
            return Ok(Provided {
                harnesses,
                workflow,
                turns,
                owners: declared
                    .iter()
                    .map(|tool| (crate::plugins::native::tool_key(&manifest.id, tool.id), ToolOwner::Native { plugin_id: manifest.id.clone(), tool_id: tool.id.to_string() }))
                    .collect(),
                checks_availability: declared.iter().filter(|tool| tool.checks_availability).map(|tool| crate::plugins::native::tool_key(&manifest.id, tool.id)).collect(),
                agents,
                tools,
                forges: native.map(|plugin| plugin.forges().iter().map(|forge| forge.descriptor()).collect()).unwrap_or_default(),
                trackers: native
                    .map(|plugin| plugin.trackers().iter().map(|tracker| (tracker.provider().to_string(), tracker.label().to_string())).collect())
                    .unwrap_or_default(),
                ..Provided::default()
            });
        }
        let answer = self.trusted.request("setup", json!({ "pluginId": manifest.id }), HOST_START_TIMEOUT).await.map_err(message_of)?;
        let setup: Setup = serde_json::from_value(answer).map_err(message_of)?;
        let tools: Vec<PluginToolEntry> =
            setup.tools.iter().map(|tool| serde_json::from_value(tool.clone())).collect::<Result<_, _>>().map_err(message_of)?;
        Ok(Provided {
            owners: tools.iter().map(|tool| (tool.key.clone(), ToolOwner::Builtin)).collect(),
            registrations: None,
            tools,
            checks_availability: setup
                .tools
                .iter()
                .filter(|tool| tool.get("checksAvailability") == Some(&Value::Bool(true)))
                .filter_map(|tool| tool.get("key").and_then(Value::as_str).map(str::to_string))
                .collect(),
            agents: setup.agents.iter().map(agent_pair).collect(),
            trackers: setup
                .trackers
                .iter()
                .map(|tracker| {
                    let text = |name: &str| tracker.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
                    (text("id"), text("label"))
                })
                .collect(),
            isolated_trackers: Vec::new(),
            forges: setup.forges.iter().map(|forge| serde_json::from_value(forge.clone())).collect::<Result<_, _>>().map_err(message_of)?,
            harnesses,
            workflow: bindings(&setup.workflow),
            turns: turn_agents(&setup.turns),
            worker: None,
        })
    }

    /// Run `setup` for every plugin in effect, swap in what they register and
    /// publish it (`plugin_runtime`, the tool library, each connection's
    /// published view). One reload runs at a time.
    pub async fn reload(&self) -> Result<()> {
        let _one = self.reloading.lock().await;
        let installed = workspace::list_plugins(&self.db).await?;
        let active: HashSet<String> = active_plugins(&installed).iter().map(|plugin| plugin.manifest.id.clone()).collect();
        let mut status: HashMap<String, Value> = HashMap::new();
        let mut provides: HashMap<String, Value> = HashMap::new();
        let mut tools: Vec<PluginToolEntry> = Vec::new();
        let mut checks_availability: HashSet<String> = HashSet::new();
        let mut agents: Vec<(String, String)> = Vec::new();
        let mut owners: HashMap<String, ToolOwner> = HashMap::new();
        let mut registrations: Map<String, Value> = Map::new();
        let mut trackers: Vec<(String, String)> = Vec::new();
        let mut isolated_trackers: HashMap<String, (String, String)> = HashMap::new();
        let mut forges: Vec<Forge> = Vec::new();
        let mut harnesses: Vec<HarnessDefinition> = Vec::new();
        // The built-ins the plugin host runs; a native one is not among them.
        let mut builtins_in_effect: Vec<String> = Vec::new();
        let mut workflow: Vec<(String, bool, WorkflowBinding)> = Vec::new();
        let mut turns: Vec<(String, String, bool)> = Vec::new();
        let mut packages: Vec<Value> = Vec::new();

        for plugin in &installed {
            let manifest = &plugin.manifest;
            if manifest.server.is_none() {
                continue;
            }
            if !active.contains(&manifest.id) {
                if let Some(process) = self.isolated.lock().await.remove(&manifest.id) {
                    process.process.stop().await;
                }
                status.insert(manifest.id.clone(), json!({ "state": "off" }));
                continue;
            }
            let outcome = if plugin.builtin { self.setup_builtin(manifest).await } else { self.setup_isolated(manifest).await };
            let outcome = outcome.and_then(|provided| {
                let mut next = harnesses.clone();
                next.extend(provided.harnesses.iter().cloned());
                match harness_definitions_problem(&next) {
                    Some(clash) => Err(clash),
                    None => Ok(provided),
                }
            });
            match outcome {
                Ok(provided) => {
                    if !provided.trackers.is_empty() {
                        provides.insert(
                            manifest.id.clone(),
                            json!({ "trackers": provided.trackers.iter().map(|(id, label)| json!({ "id": id, "label": label })).collect::<Vec<_>>() }),
                        );
                    }
                    tools.extend(provided.tools);
                    checks_availability.extend(provided.checks_availability);
                    agents.extend(provided.agents);
                    owners.extend(provided.owners);
                    if let Some(registered) = provided.registrations {
                        registrations.insert(manifest.id.clone(), registered);
                    }
                    trackers.extend(provided.trackers);
                    for (key, _, tracker_id) in provided.isolated_trackers {
                        isolated_trackers.insert(key, (manifest.id.clone(), tracker_id));
                    }
                    forges.extend(provided.forges);
                    harnesses.extend(provided.harnesses);
                    workflow.extend(provided.workflow.into_iter().map(|binding| (manifest.id.clone(), plugin.builtin, binding)));
                    turns.extend(provided.turns.into_iter().map(|agent| (agent, manifest.id.clone(), plugin.builtin)));
                    packages.extend(provided.worker);
                    if plugin.builtin && !manifest.server.as_ref().is_some_and(PluginServer::is_native) {
                        builtins_in_effect.push(manifest.id.clone());
                    }
                    status.insert(manifest.id.clone(), json!({ "state": "running" }));
                }
                Err(error) => {
                    println!("[plugin {}] failed to start: {error}", manifest.id);
                    status.insert(manifest.id.clone(), json!({ "state": "failed", "error": error }));
                }
            }
        }
        let installed_ids: HashSet<&str> = installed.iter().map(|plugin| plugin.manifest.id.as_str()).collect();
        let gone: Vec<Arc<Isolated>> = {
            let mut isolated = self.isolated.lock().await;
            let ids: Vec<String> = isolated.keys().filter(|id| !installed_ids.contains(id.as_str())).cloned().collect();
            ids.iter().filter_map(|id| isolated.remove(id)).collect()
        };
        for plugin in gone {
            plugin.process.stop().await;
        }

        let mut by_key: Vec<PluginToolEntry> = Vec::new();
        for tool in tools {
            match by_key.iter_mut().find(|entry| entry.key == tool.key) {
                Some(entry) => *entry = tool,
                None => by_key.push(tool),
            }
        }
        register_plugin_tools(&self.db, &by_key).await?;
        let mut tracker_registry: Vec<(String, String)> = Vec::new();
        for (provider, label) in trackers {
            match tracker_registry.iter_mut().find(|(known, _)| *known == provider) {
                Some(entry) => entry.1 = label,
                None => tracker_registry.push((provider, label)),
            }
        }
        let forges: Vec<Forge> = forges.into_iter().filter(|forge| forge.id != "local").collect();
        let isolated_list: Vec<Value> = isolated_trackers
            .keys()
            .filter_map(|key| tracker_registry.iter().find(|(provider, _)| provider == key))
            .map(|(key, label)| json!({ "key": key, "label": label }))
            .collect();
        *self.in_effect.write().unwrap_or_else(|p| p.into_inner()) = InEffect {
            forges: forges.clone(),
            tools: owners,
            lease_tools: by_key.clone(),
            checks_availability: checks_availability.clone(),
            agents: agents.clone(),
            isolated_trackers: isolated_trackers.clone(),
            trackers: tracker_registry.iter().map(|(provider, _)| provider.clone()).collect(),
            workflow,
            turns,
        };
        let activated = self
            .trusted
            .request(
                "activate",
                json!({
                    "plugins": builtins_in_effect,
                    "isolatedTrackers": isolated_list,
                    "harnesses": harnesses,
                    "nativeTrackers": crate::plugins::native::native_tracker_providers(),
                }),
                HOST_START_TIMEOUT,
            )
            .await;
        if let Err(error) = &activated {
            eprintln!("[server] the plugin host could not put the plugins in effect: {error}");
        }
        // A restarted host listens on a new port.
        match self.trusted.request("routes", json!({}), HOST_START_TIMEOUT).await.map(serde_json::from_value::<routes::Served>) {
            Ok(Ok(served)) => *self.served.write().unwrap_or_else(|p| p.into_inner()) = served,
            Ok(Err(error)) => eprintln!("[server] the plugin host described its routes oddly: {error}"),
            Err(error) => eprintln!("[server] the plugin host is not serving the plugins' routes: {error}"),
        }

        let plugins: Map<String, Value> = installed
            .iter()
            .map(|InstalledPlugin { manifest, .. }| {
                let mut state = Map::new();
                if let Some(server) = status.get(&manifest.id) {
                    state.insert("server".into(), server.clone());
                }
                if let Some(provided) = provides.get(&manifest.id) {
                    state.insert("provides".into(), provided.clone());
                }
                (manifest.id.clone(), Value::Object(state))
            })
            .collect();
        let published = json!({
            "tools": by_key.iter().map(|tool| tool.key.clone()).collect::<Vec<_>>(),
            "trackers": tracker_registry.iter().map(|(provider, label)| json!({ "provider": provider, "label": label })).collect::<Vec<_>>(),
            "forges": forges.iter().map(|forge| json!({ "id": forge.id, "label": forge.label, "remoteHostsContaining": forge.remote_hosts_containing })).collect::<Vec<_>>(),
            "plugins": plugins,
        });
        for (id, provides) in [(INSTALLED_ROW, Value::Object(registrations)), ("current", published)] {
            sqlx::query(
                "insert into plugin_runtime (id, provides, updated_at) values ($1, $2::jsonb, now())
                 on conflict (id) do update set provides = excluded.provides, updated_at = now()",
            )
            .bind(id)
            .bind(&provides)
            .execute(&self.db)
            .await?;
        }
        if activated.is_ok() {
            if let Err(error) = self.trusted.request("integrations.publish", json!({}), CALL_TIMEOUT).await {
                eprintln!("[server] could not publish the integrations' views: {error}");
            }
        }
        if let Err(error) = self.publish_native_views(&json!({})).await {
            eprintln!("[server] could not publish the native trackers' views: {error:#}");
        }
        *self.detected.lock().unwrap_or_else(|p| p.into_inner()) = None;
        if let Some(hub) = self.hub.get() {
            hub.set_worker_plugins(Value::Array(packages));
        }
        Ok(())
    }

    /// A call to the built-in host. A host that had stopped is started again
    /// and the plugins are put back in effect first.
    async fn trusted_call(&self, method: &str, params: Value) -> Result<Value, CallError> {
        if !self.trusted.running().await {
            self.reload().await.map_err(|err| CallError::new(format!("{err:#}")))?;
        }
        self.trusted.request(method, params, CALL_TIMEOUT).await
    }

    /// Every plugin handler subscribed to `event` on `agent`, in reload order,
    /// with what each answered. A handler that throws fails the delivery, as in TypeScript.
    pub async fn workflow_event(&self, agent: &str, event: &str, project_id: &str, payload: &Value, delivery: &Value) -> Result<Vec<Value>, CallError> {
        let mut plugins: Vec<(String, bool)> = Vec::new();
        for (plugin, builtin, binding) in &self.in_effect.read().unwrap_or_else(|p| p.into_inner()).workflow {
            if binding.agent == agent && binding.event == event && !plugins.iter().any(|(known, _)| known == plugin) {
                plugins.push((plugin.clone(), *builtin));
            }
        }
        let params = json!({ "agent": agent, "event": event, "projectId": project_id, "payload": payload, "delivery": delivery });
        let mut results = Vec::new();
        for (plugin_id, builtin) in plugins {
            if let Some(native) = crate::plugins::native::native_plugin(&plugin_id).filter(|_| builtin) {
                let reach = self.reach();
                let call = crate::plugins::native::WorkflowCall { agent, event, project_id, payload, delivery };
                results.push(native.workflow_event(&reach, call).await.map_err(|err| CallError::new(format!("{err:#}")))?);
                continue;
            }
            if builtin {
                let mut params = params.clone();
                params["pluginId"] = json!(plugin_id);
                // The built-in host answers once per handler the plugin subscribed.
                let answers = self.trusted_call("workflow.event", params).await?;
                results.extend(answers.as_array().cloned().unwrap_or_default());
                continue;
            }
            let plugin = self.isolated.lock().await.get(&plugin_id).cloned().ok_or_else(|| CallError::new("The plugin is not running"))?;
            if !plugin.process.running().await {
                self.isolated_setup(&plugin).await?;
            }
            results.push(plugin.process.request("workflow.event", params.clone(), CALL_TIMEOUT).await?);
        }
        Ok(results)
    }

    /// The node containers a plugin in effect subscribed to `event` on, each once.
    /// A signal (`signal.pr.merged`, …) is delivered to these through
    /// [`Self::workflow_event`], as a graph-routed event is.
    pub fn subscribed_agents(&self, event: &str) -> Vec<String> {
        let mut agents: Vec<String> = Vec::new();
        for (_, _, binding) in &self.in_effect.read().unwrap_or_else(|p| p.into_inner()).workflow {
            if binding.event == event && !agents.contains(&binding.agent) {
                agents.push(binding.agent.clone());
            }
        }
        agents
    }

    /// Whether a plugin in effect handles the turn results of the node container `agent`.
    pub fn handles_turns(&self, agent: &str) -> bool {
        self.in_effect.read().unwrap_or_else(|p| p.into_inner()).turns.iter().any(|(known, ..)| known == agent)
    }

    /// A finished node turn, to the plugin that registered its container (`onResult`).
    pub async fn turns_result(&self, agent: &str, result: Value) -> Result<Value, CallError> {
        let owner = self.in_effect.read().unwrap_or_else(|p| p.into_inner()).turns.iter().find(|(known, ..)| known == agent).cloned();
        let (_, plugin_id, builtin) = owner.ok_or_else(|| CallError::new(format!("No turn handler for {agent}")))?;
        if let Some(native) = crate::plugins::native::native_plugin(&plugin_id).filter(|_| builtin) {
            return native.turn_result(&self.reach(), &result).await.map_err(|err| CallError::new(format!("{err:#}")));
        }
        let params = json!({ "agent": agent, "result": result });
        if builtin {
            return self.trusted_call("turns.result", params).await;
        }
        self.isolated_request(&plugin_id, "turns.result", params).await.map_err(CallError::new)
    }

    /// The tracker whose settings and claim apply to a ticket (`trackerForTask`): the one
    /// its card came from, else the one that governs cards from no tracker.
    pub async fn tracker_for_task(&self, external_source: Option<&str>) -> Result<Option<TaskTracker>, CallError> {
        let describe = |tracker: &dyn crate::plugins::native::NativeTracker| TaskTracker {
            provider: tracker.provider().to_string(),
            label: tracker.label().to_string(),
            ticket_noun: tracker.ticket_noun().to_string(),
        };
        if let Some(native) = external_source.and_then(|source| self.native_tracker_in_effect(source)) {
            return Ok(Some(describe(native)));
        }
        let answer = self.trusted_call("tracker.forTask", json!({ "externalSource": external_source })).await?;
        let hosted: Option<TaskTracker> = serde_json::from_value(answer).ok();
        if external_source.is_some() {
            return Ok(hosted);
        }
        // A card from no tracker: the first tracker in registration order that governs such cards, native or not.
        let order = self.in_effect.read().unwrap_or_else(|p| p.into_inner()).trackers.clone();
        for provider in order {
            if let Some(native) = self.native_tracker_in_effect(&provider).filter(|tracker| tracker.governs_local_cards()) {
                return Ok(Some(describe(native)));
            }
            if hosted.as_ref().is_some_and(|tracker| tracker.provider == provider) {
                return Ok(hosted);
            }
        }
        Ok(hosted)
    }

    /// The native tracker with this provider, while it is in effect.
    fn native_tracker_in_effect(&self, provider: &str) -> Option<&'static dyn crate::plugins::native::NativeTracker> {
        let in_effect = self.in_effect.read().unwrap_or_else(|p| p.into_inner()).trackers.iter().any(|known| known == provider);
        crate::plugins::native::native_tracker(provider).filter(|_| in_effect)
    }

    /// The plugin tools in effect as a lease in `project_id` sees them
    /// (`pluginTools`, with each tool's `available` asked of its plugin; one
    /// that fails to answer is unavailable, as in `resolveLeaseToolGrants`).
    pub async fn lease_tools(&self, project_id: &str) -> HashMap<String, PluginLeaseTool> {
        let (tools, checks, owners) = {
            let in_effect = self.in_effect.read().unwrap_or_else(|p| p.into_inner());
            (in_effect.lease_tools.clone(), in_effect.checks_availability.clone(), in_effect.tools.clone())
        };
        let mut out = HashMap::new();
        for tool in tools {
            let available = if !checks.contains(&tool.key) {
                true
            } else if let Some(ToolOwner::Native { plugin_id, tool_id }) = owners.get(&tool.key) {
                match crate::plugins::native::native_plugin(plugin_id) {
                    Some(native) => native.tool_available(&self.reach(), tool_id, project_id).await,
                    None => false,
                }
            } else {
                self.trusted_call("tool.available", json!({ "key": tool.key, "projectId": project_id })).await.is_ok_and(|answer| answer == Value::Bool(true))
            };
            let usage = tool.usage.as_str().map(str::to_string);
            out.insert(tool.key.clone(), PluginLeaseTool { usage, available });
        }
        out
    }

    /// `agentInstructions(role)`: what the plugins in effect add to one agent role's instructions.
    pub fn agent_instructions(&self, role: &str) -> Vec<String> {
        let in_effect = self.in_effect.read().unwrap_or_else(|p| p.into_inner());
        in_effect.agents.iter().filter(|(agent, _)| agent == role).map(|(_, instructions)| instructions.clone()).collect()
    }

    /// The forges in effect, in registration order, without the local fallback (`forgesInEffect`).
    pub fn forges(&self) -> Vec<Forge> {
        self.in_effect.read().unwrap_or_else(|p| p.into_inner()).forges.clone()
    }

    /// `getProvider`: a forge in effect by id, or the local fallback.
    pub fn provider(&self, id: &str) -> Option<Provider> {
        if id == LOCAL_PROVIDER {
            return Some(Provider::Local);
        }
        self.forges().into_iter().find(|forge| forge.id == id).map(Provider::Forge)
    }

    /// `providerForRemote`: an explicit choice in effect wins, else the forge that owns the host, else the local fallback.
    pub fn provider_for_remote(&self, remote_url: Option<&str>, explicit: Option<&str>) -> Provider {
        let forges = self.forges();
        let listed: Vec<ForgeInEffect> = forges
            .iter()
            .map(|forge| ForgeInEffect { id: forge.id.clone(), label: forge.label.clone(), remote_hosts_containing: forge.remote_hosts_containing.clone() })
            .collect();
        let id = provider_for_remote(&listed, remote_url, explicit);
        forges.into_iter().find(|forge| forge.id == id).map_or(Provider::Local, Provider::Forge)
    }

    /// `method` (a dotted path: `ci.runs`) on a forge in effect.
    pub async fn forge_call(&self, forge: &str, method: &str, args: Value) -> Result<Value, CallError> {
        self.dispatch_forge(forge, method, args, false).await
    }

    /// [`Self::forge_call`] with the built-in host's database added to the
    /// first argument, an options object. A native forge reaches the database itself.
    pub async fn forge_call_with_db(&self, forge: &str, method: &str, args: Value) -> Result<Value, CallError> {
        self.dispatch_forge(forge, method, args, true).await
    }

    /// Every forge call: a native forge in effect answers here, any other in the plugin host.
    async fn dispatch_forge(&self, forge: &str, method: &str, args: Value, db: bool) -> Result<Value, CallError> {
        if let Some(native) = crate::plugins::native::native_forge(forge) {
            if !self.forges().iter().any(|entry| entry.id == forge) {
                return Err(CallError::new(format!("No forge \"{forge}\" is in effect")));
            }
            let args = match args {
                Value::Array(args) => args,
                _ => Vec::new(),
            };
            return native.call(&self.reach(), method, args).await;
        }
        let mut params = json!({ "forge": forge, "method": method, "args": args });
        if db {
            params["db"] = Value::Bool(true);
        }
        self.trusted_call("forge.call", params).await
    }

    /// Tell the CI plugin a workstream's branch CI newly read as failed (`setBranchCiFailedListener`).
    pub async fn branch_ci_failed(&self, workstream_id: &str) -> Result<(), CallError> {
        crate::plugins::ci_responder::on_branch_ci_failed(&self.reach(), workstream_id).await.map_err(|err| CallError::new(format!("{err:#}")))
    }

    /// Whether `forge` is in effect and offers a repository catalog (`getProvider(id)?.repositories`).
    pub fn creates_repositories(&self, forge: &str) -> bool {
        self.forges().iter().any(|entry| entry.id == forge && entry.repositories)
    }

    /// `sealedForgeAccess`: the forge's git credential for `remote_url`, sealed
    /// to one approved public key; null without a key or a credential.
    pub async fn sealed_forge_access(&self, remote_url: &str, public_key: Option<&str>) -> Value {
        let env = self.forge_git_env(remote_url).await;
        let access = split_git_config_env(&env);
        let has_credential = !access.env.is_empty() || !access.config.is_empty();
        match public_key {
            Some(key) if has_credential => seal_forge_git_access(&access, key).ok().and_then(|sealed| serde_json::to_value(sealed).ok()).unwrap_or(Value::Null),
            _ => Value::Null,
        }
    }

    /// `detectProviders`: every forge's credential probe, then the local mirror. Cached for 15 s.
    pub async fn providers(&self, refresh: bool) -> Value {
        if !refresh {
            if let Some((at, statuses)) = self.detected.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                if at.elapsed() < DETECT_CACHE {
                    return statuses.clone();
                }
            }
        }
        let forges = self.forges();
        let mut statuses: Vec<Value> = join_all(forges.iter().map(|forge| async move {
            match self.forge_call(&forge.id, "detect", json!([])).await {
                Ok(status) => status,
                Err(error) => json!({
                    "id": forge.id,
                    "label": forge.label,
                    "available": false,
                    "account": null,
                    "host": null,
                    "detail": error.message,
                    "capabilities": { "push": false, "changeRequests": false },
                }),
            }
        }))
        .await;
        statuses.push(json!({
            "id": "local",
            "label": "Local mirror",
            "available": true,
            "account": null,
            "host": null,
            "detail": "integrates by fast-forward; no remote or review step",
            "capabilities": { "push": false, "changeRequests": false },
        }));
        let statuses = Value::Array(statuses);
        *self.detected.lock().unwrap_or_else(|p| p.into_inner()) = Some((Instant::now(), statuses.clone()));
        statuses
    }

    /// `repositoryOwners`: the owners each forge that can create a repository offers.
    pub async fn repository_owners(&self) -> Value {
        let forges: Vec<Forge> = self.forges().into_iter().filter(|forge| forge.owners).collect();
        let answers = join_all(forges.iter().map(|forge| async move {
            match self.forge_call(&forge.id, "repositories.owners", json!([])).await {
                Ok(owners) => json!({ "forge": forge.id, "label": forge.label, "owners": owners, "error": null }),
                Err(error) => json!({ "forge": forge.id, "label": forge.label, "owners": [], "error": error.message }),
            }
        }))
        .await;
        json!({ "forges": answers })
    }

    /// `forgeGitEnv`, never failing: what git needs to reach `remote_url`, from
    /// the forge that owns it; nothing for the local mirror, a forge without
    /// `gitEnv`, or a call that failed.
    pub async fn forge_git_env(&self, remote_url: &str) -> IndexMap<String, String> {
        self.try_forge_git_env(remote_url).await.unwrap_or_default()
    }

    /// [`PluginHost::forge_git_env`] with the forge's failure, as the hub link's `git-env` answered it.
    pub async fn try_forge_git_env(&self, remote_url: &str) -> Result<IndexMap<String, String>, CallError> {
        let Some((forge, _)) = self.forge_for_remote(remote_url) else { return Ok(IndexMap::new()) };
        let env = match self.forge_call(&forge, "gitEnv", json!([remote_url])).await {
            Ok(env) => env,
            // `provider.gitEnv?.()`: a forge without `gitEnv` lends no credential (the host's `It has no gitEnv`).
            Err(err) if err.message == "It has no gitEnv" => return Ok(IndexMap::new()),
            Err(err) => return Err(err),
        };
        Ok(env
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, value)| value.as_str().map(|value| (name.clone(), value.to_string())))
            .collect())
    }

    /// A tracker's method: a native tracker's here, any other on the built-in
    /// host (which proxies an installed plugin's tracker to its process). With
    /// `notify` the answer is `{ result, notified }`.
    pub async fn tracker_call(&self, provider: &str, method: &str, args: Vec<Value>, with: TrackerCall) -> Result<Value, CallError> {
        if let Some(native) = self.native_tracker_in_effect(provider) {
            let answer = native.call(&self.reach(), method, args).await?;
            return Ok(if with.notify { json!({ "result": answer.result, "notified": answer.notified }) } else { answer.result });
        }
        self.trusted_call("tracker.call", json!({ "provider": provider, "method": method, "args": args, "db": with.db, "notify": with.notify }))
            .await
    }

    /// `publishIntegrationViews` for the connections `only` names (`{ id }`,
    /// `{ provider }`), or for all with `{}`: the built-in host publishes its
    /// trackers' connections, and this server the native trackers'.
    pub async fn publish_integrations(&self, only: Value) -> Result<(), CallError> {
        self.trusted_call("integrations.publish", only.clone()).await?;
        self.publish_native_views(&only).await.map_err(|err| CallError::new(format!("{err:#}")))
    }

    async fn publish_native_views(&self, only: &Value) -> Result<()> {
        let in_effect = self.in_effect.read().unwrap_or_else(|p| p.into_inner()).trackers.clone();
        crate::domain::project_integrations::publish_native_views(&self.db, only, &in_effect).await
    }

    /// `providerForRemote`: the forge in effect that owns `remote_url`, as (id, label); `None` for the local mirror.
    pub fn forge_for_remote(&self, remote_url: &str) -> Option<(String, String)> {
        let forges = self.forges();
        let described: Vec<ForgeInEffect> = forges
            .iter()
            .map(|forge| ForgeInEffect { id: forge.id.clone(), label: forge.label.clone(), remote_hosts_containing: forge.remote_hosts_containing.clone() })
            .collect();
        let id = crate::domain::providers::provider_for_remote(&described, Some(remote_url), None);
        forges.into_iter().find(|forge| forge.id == id).map(|forge| (forge.id, forge.label))
    }

    /// Where to forward a request one of the built-in plugins' routes serves,
    /// starting the built-in host again first when it had stopped.
    pub async fn route_base(&self, method: &str, path: &str) -> Option<String> {
        if !self.served.read().unwrap_or_else(|p| p.into_inner()).serves(method, path) {
            return None;
        }
        if !self.trusted.running().await {
            if let Err(error) = self.reload().await {
                eprintln!("[server] the plugin host did not start again: {error:#}");
            }
        }
        let url = self.served.read().unwrap_or_else(|p| p.into_inner()).url.clone();
        (!url.is_empty()).then_some(url)
    }

    /// Fetch a plugin's source and return its manifest, ready to be stored
    /// (`PluginRuntime.prepare`). A pasted manifest that names server code is
    /// fetched too, so what runs is what the source holds at that revision.
    async fn prepare(&self, manifest: Option<&PluginManifest>, source: Option<&autopilot_contracts::workspace::PluginSource>) -> Result<PluginManifest, String> {
        let fetch_from = source.or(manifest.filter(|m| m.server.is_some() && m.source.kind != "builtin").map(|m| &m.source));
        let manifest = match fetch_from {
            Some(source) => source::fetch_plugin(&self.data_dir, source).await?,
            None => manifest.cloned().ok_or("Give a manifest or a source")?,
        };
        if let Some(problem) = manifest_problem(&manifest) {
            return Err(problem);
        }
        Ok(manifest)
    }

    /// `plugin.install`, `plugin.enable`, `plugin.disable` and `plugin.uninstall`.
    pub async fn execute(&self, command: &CommandInput) -> Result<Value> {
        let outcome = match command {
            CommandInput::PluginInstall(install) => {
                let manifest = match self.prepare(install.manifest.as_deref(), install.source.as_deref()).await {
                    Ok(manifest) => manifest,
                    Err(error) => return Ok(refused(error)),
                };
                let approved = install.approve.clone().unwrap_or_default();
                if unapproved_permissions(&manifest, &approved).iter().any(|permission| permission == PERMISSION_WORKER_EXECUTE) {
                    return Ok(refused(format!(
                        "\"{}\" runs its own programs on your worker computers. Install it again with that allowed if you trust where it comes from.",
                        manifest.name
                    )));
                }
                workspace::install_plugin(&self.db, &manifest).await?
            }
            CommandInput::PluginEnable(plugin) => workspace::set_plugin_enabled(&self.db, &plugin.plugin_id, true).await?,
            CommandInput::PluginDisable(plugin) => workspace::set_plugin_enabled(&self.db, &plugin.plugin_id, false).await?,
            CommandInput::PluginUninstall(plugin) => {
                let outcome = workspace::uninstall_plugin(&self.db, &plugin.plugin_id).await?;
                if outcome.is_ok() {
                    self.forget(&plugin.plugin_id).await?;
                }
                outcome
            }
            CommandInput::ProjectIntegrationSave(input) => return integrations::save(self, input).await,
            CommandInput::ProjectIntegrationDelete(input) => return integrations::delete(&self.db, input).await,
            CommandInput::ProjectIntegrationSync(input) => return integrations::sync(self, input).await,
            _ => return Ok(refused("Not a plugin command")),
        };
        let workspace = match outcome {
            Ok(workspace) => workspace,
            Err(error) => return Ok(refused(error)),
        };
        self.reload().await?;
        let mut conn = self.db.acquire().await?;
        crate::stream::publish_hint(&mut conn, StreamHintKind::Workspace).await?;
        Ok(done(json!({ "workspace": workspace })))
    }

    /// Remove what an uninstalled plugin left behind: its process and its data.
    async fn forget(&self, plugin_id: &str) -> Result<()> {
        if let Some(plugin) = self.isolated.lock().await.remove(plugin_id) {
            plugin.process.stop().await;
        }
        storage::clear(&self.db, plugin_id).await?;
        Ok(())
    }

    pub async fn stop(&self) {
        for (_, plugin) in self.isolated.lock().await.drain() {
            plugin.process.stop().await;
        }
        self.trusted.stop().await;
    }
}

/// `node` as a path: an installed plugin's process starts with no `PATH` to look it up on.
fn on_path(program: &Path) -> PathBuf {
    if program.components().count() > 1 {
        return program.to_path_buf();
    }
    std::env::var_os("PATH")
        .and_then(|path| std::env::split_paths(&path).map(|dir| dir.join(program)).find(|candidate| candidate.is_file()))
        .unwrap_or_else(|| program.to_path_buf())
}

/// `toolEntry` for an installed plugin's tool descriptor.
fn tool_entry(plugin_id: &str, tool: &Value) -> PluginToolEntry {
    let id = tool.get("id").and_then(Value::as_str).unwrap_or_default();
    PluginToolEntry {
        key: format!("{plugin_id}.{id}"),
        plugin_id: plugin_id.to_string(),
        name: tool.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
        description: tool.get("description").cloned().unwrap_or(Value::Null),
        usage: tool.get("usage").cloned().unwrap_or(Value::Null),
        permission: tool.get("permission").cloned().unwrap_or(Value::Null),
        parameters: tool.get("parameters").cloned().filter(|value| !value.is_null()).unwrap_or(json!([])),
        roles: tool.get("roles").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),
    }
}

/// An agent extension as `setAgentExtensions` keeps it: (role, instructions).
fn agent_pair(raw: &Value) -> (String, String) {
    let text = |name: &str| raw.get(name).and_then(Value::as_str).unwrap_or_default().to_string();
    (text("role"), text("instructions"))
}

/// `agentExtension`: a known role and bounded, non-empty instructions.
fn agent_extension(raw: &Value) -> Result<(), String> {
    let role = raw.get("role").cloned().unwrap_or(Value::Null);
    if serde_json::from_value::<ToolRole>(role.clone()).is_err() {
        let shown = match &role {
            Value::String(text) => text.clone(),
            Value::Null => "undefined".into(),
            other => other.to_string(),
        };
        return Err(format!("It extends an agent this Autopilot does not have: {shown}"));
    }
    let instructions = raw.get("instructions").and_then(Value::as_str).map(autopilot_contracts::js::trim).unwrap_or_default();
    if instructions.is_empty() {
        return Err("An agent extension needs instructions".into());
    }
    if instructions.encode_utf16().count() > AGENT_INSTRUCTIONS_MAX {
        return Err(format!(
            "Its instructions for the {} agent are over {AGENT_INSTRUCTIONS_MAX} characters",
            role.as_str().unwrap_or_default()
        ));
    }
    Ok(())
}

/// `pluginHarness`: a harness an installed plugin described, run by its own worker module under its id.
fn plugin_harness(raw: &Value) -> Result<HarnessDefinition, String> {
    let empty = Map::new();
    let given = raw.as_object().unwrap_or(&empty);
    let id = given.get("id").and_then(Value::as_str).unwrap_or_default();
    let valid_id = id.len() >= 2
        && id.len() <= 40
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid_id {
        return Err("A harness id is 2 to 40 lowercase letters, digits or dashes".into());
    }
    let name = given.get("name").and_then(Value::as_str).map(autopilot_contracts::js::trim).unwrap_or_default();
    if name.is_empty() {
        return Err(format!("Harness {id} has no name"));
    }
    let strings = |key: &str| -> Value {
        json!(given.get(key).and_then(Value::as_array).into_iter().flatten().filter(|entry| entry.is_string()).cloned().collect::<Vec<_>>())
    };
    let mut definition = given.clone();
    definition.insert("name".into(), json!(autopilot_contracts::js::truncate(name, 80)));
    definition.insert("binaries".into(), strings("binaries"));
    definition.insert("adapter".into(), json!(id));
    definition.insert("homepage".into(), given.get("homepage").filter(|value| value.is_string()).cloned().unwrap_or(json!("")));
    definition.insert("versionArgs".into(), strings("versionArgs"));
    serde_json::from_value(Value::Object(definition)).map_err(|err| format!("Harness {id} is not valid: {err}"))
}
