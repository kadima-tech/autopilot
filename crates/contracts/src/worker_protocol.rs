//! Worker protocol versions and the lease's `chat` block: v1 messages are prefixed by `purpose`, v2 messages
//! name their `surface`. Absent means 1.

use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use crate::chat::{ChatActivityMode, ChatOutputSpec, ChatSession, ChatSurface, ChatWorkspace, ToolGrantId};
use crate::prompt_parts::PromptPartId;
use crate::harness_credentials::SealedBoxEnvelope;
use crate::tools::LeaseToolGrant;
use crate::{contract, view};

pub const WORKER_PROTOCOL_VERSION: i64 = 2;

/// The lease purposes protocol v1 knew; a workstream run has none.
#[contract]
pub enum LeasePurpose {
    Planning,
    Breakout,
    Design,
    Supervisor,
    Canvas,
}

/// The lease's task objective is written to `file`; the harness gets `objective` with `{path}` replaced by its path.
#[view]
pub struct LeaseContextFile {
    pub file: String,
    pub objective: String,
}

/// What a worker needs to run one chat turn, whatever surface it belongs to.
#[view]
pub struct LeaseChat {
    /// A built-in chat surface, or a plugin node container id.
    pub surface: String,
    /// Prompt parts the run is granted, laid out by `compose_prompt`.
    pub prompt_parts: Vec<PromptPartId>,
    /// Tool verbs the run may call and where each posts; anything else is refused.
    pub tool_grants: Vec<LeaseToolGrant>,
    /// What plugins add to this agent's instructions, one entry per plugin.
    #[contract(optional)]
    pub instructions: Option<Vec<String>>,
    pub workspace: ChatWorkspace,
    /// `harness-resume`: one harness session per chat, so its scratch workspace is kept per chat; absent, each turn starts fresh.
    #[contract(optional)]
    pub session: Option<ChatSession>,
    #[contract(optional)]
    pub context_file: Option<LeaseContextFile>,
    #[contract(optional)]
    pub output: Option<ChatOutputSpec>,
    pub activity: ChatActivityMode,
}

/// How a runtime reaches a lease's workspace.
#[contract]
pub enum WorkspaceTransport {
    Shared,
    Git,
}

/// How many changed paths a `complete` message lists at most.
pub const MAX_REPORTED_CHANGED_PATHS: i64 = 500;

const OUTPUT_UNUSABLE: &str = "The output file could not be used: ";

/// A turn's error when the harness wrote its output file but the file is not usable JSON; the turn's owner can ask the harness to correct it.
pub fn output_unusable(problem: &str) -> String {
    format!("{OUTPUT_UNUSABLE}{problem}")
}

/// What was wrong with the output file, when a turn failed because of it.
pub fn output_unusable_in(error: &str) -> Option<&str> {
    error.split_once(OUTPUT_UNUSABLE).map(|(_, problem)| problem.trim()).filter(|problem| !problem.is_empty())
}

/// Where a workstream's branch lives for a `git` transport lease.
#[contract]
pub enum LeaseGitMode {
    Mirror,
    Forge,
}

/// What a `git` transport worker needs to check a workstream out and hand its commits back; without `mode` it is a mirror lease.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum LeaseGit {
    Forge(LeaseGitForgeWorkspace),
    Mirror(LeaseGitMirror),
}

#[cfg(feature = "docs")]
impl crate::docs::DocType for LeaseGit {
    fn doc_type(docs: &mut crate::docs::Docs) -> serde_json::Value {
        serde_json::json!({ "anyOf": [<LeaseGitForgeWorkspace as crate::docs::DocType>::doc_type(docs), <LeaseGitMirror as crate::docs::DocType>::doc_type(docs)] })
    }
}

/// The branch lives on the forge; the control plane is sent only commit ids.
#[view]
pub struct LeaseGitForgeWorkspace {
    pub mode: LeaseGitMode,
    pub repo_id: String,
    pub branch: String,
    pub base_branch: String,
    /// The head the control plane last recorded; null before the first push.
    pub expected_head: Option<String>,
    pub forge: LeaseGitForge,
    /// A checkout on the worker's own computer to fetch from first; a cache hint only.
    #[contract(optional)]
    pub local_seed: Option<String>,
    #[contract(optional)]
    pub keep: Option<String>,
}

/// A branch against its base, measured on the worker.
#[view]
pub struct WorkspaceDiffStat {
    pub files: i64,
    pub additions: i64,
    pub deletions: i64,
}

/// The branch lives in the control plane's mirror, behind its git endpoint.
#[view]
pub struct LeaseGitMirror {
    #[contract(optional)]
    pub mode: Option<LeaseGitMode>,
    /// The control plane's git endpoint, as a path resolved against the control URL.
    pub url: String,
    pub repo_id: String,
    pub branch: String,
    /// The branch tip when the lease was granted.
    pub head_sha: String,
    /// Mirror ref holding the latest base; null when the mirror has none.
    pub base_ref: Option<String>,
    /// The only ref this lease may push.
    pub push_ref: String,
    /// Bearer token for the endpoint, valid while the lease is.
    pub token: String,
    /// The forge remote the worker fetches the repository itself from.
    #[contract(optional)]
    pub forge: Option<LeaseGitForge>,
    #[contract(optional)]
    pub local_seed: Option<String>,
    /// After an interrupted attempt, the commit subject that keeps what it left.
    #[contract(optional)]
    pub keep: Option<String>,
}

/// The repository's forge remote, as a `git` transport worker reaches it.
#[view]
pub struct LeaseGitForge {
    /// The forge's clone URL.
    pub url: String,
    /// The forge credential sealed to the runtime's public key; null without one.
    pub access: Option<SealedBoxEnvelope>,
    /// Where the worker asks, with its run token, for the current credential; absent when the control plane cannot renew one.
    #[contract(optional)]
    pub refresh_url: Option<String>,
}

/// Run-scoped tool endpoints as v1 leases carry them.
#[view]
#[derive(Default)]
pub struct LeaseToolUrls {
    #[contract(optional)]
    pub open_change_url: Option<Option<String>>,
    #[contract(optional)]
    pub image_url: Option<Option<String>>,
    #[contract(optional)]
    pub planning_url: Option<Option<String>>,
    #[contract(optional)]
    pub memory_url: Option<Option<String>>,
}

impl LeaseToolUrls {
    fn url(&self, id: ToolGrantId) -> Option<&str> {
        let field = match id {
            ToolGrantId::PrOpen => &self.open_change_url,
            ToolGrantId::ImageAdd => &self.image_url,
            ToolGrantId::MemoryPropose => &self.memory_url,
            _ => &self.planning_url,
        };
        field.as_ref()?.as_deref().filter(|url| !url.is_empty())
    }
}

struct SurfaceLease {
    prompt_parts: Vec<PromptPartId>,
    tools: Vec<ToolGrantId>,
    workspace: ChatWorkspace,
    session: Option<ChatSession>,
    context_file: Option<(String, String)>,
    output: Option<crate::chat::ChatOutputSpec>,
    activity: ChatActivityMode,
    surface: String,
}

fn surface_lease(surface: &str) -> Option<SurfaceLease> {
    let fields = crate::workflow_events::lease_fields(surface)?;
    Some(SurfaceLease {
        prompt_parts: fields.prompt,
        tools: fields.tools,
        workspace: fields.workspace,
        session: fields.session,
        context_file: fields.context_file,
        output: fields.output,
        activity: fields.activity,
        surface: fields.surface,
    })
}

/// Options for [`lease_chat`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeaseChatOptions<'a> {
    pub conflict_fix: bool,
    pub tools: Option<&'a LeaseToolUrls>,
    /// Resolved grants from the shared tool library; they replace the surface's static defaults.
    pub tool_grants: Option<Vec<LeaseToolGrant>>,
    /// What plugins add to the agent's instructions for this role.
    pub instructions: Option<Vec<String>>,
    /// The supervisor surface's voice chat: the voice role, which works through its tool grants.
    pub voice: bool,
}

/// The `chat` block for one built-in surface; a tool is granted only when the run has an endpoint for it.
pub fn lease_chat(surface: ChatSurface, options: &LeaseChatOptions) -> LeaseChat {
    lease_chat_for(surface.as_str(), options).expect("a built-in chat surface is in the catalog")
}

/// The `chat` block for a built-in surface or a registered plugin node; `None` when nothing in the catalog addresses `surface`.
pub fn lease_chat_for(surface: &str, options: &LeaseChatOptions) -> Option<LeaseChat> {
    use PromptPartId as P;
    let mut lease = surface_lease(surface)?;
    let voice = surface == "supervisor" && options.voice;
    if voice {
        // A voice turn's context is small and arrives in the objective, saving the model a file read before it can answer.
        lease.context_file = None;
    }
    let mut parts: Vec<PromptPartId> = if surface == "workstream" && options.conflict_fix {
        let mut parts = vec![P::RulesWorktree, P::RulesConflictFix];
        parts.extend_from_slice(&lease.prompt_parts[1..]);
        parts
    } else if voice {
        vec![P::RoleVoice]
    } else {
        lease.prompt_parts.to_vec()
    };
    let tool_grants: Vec<LeaseToolGrant> = match &options.tool_grants {
        Some(grants) => grants.clone(),
        None => lease
            .tools
            .iter()
            .filter_map(|id| {
                let url = options.tools?.url(*id)?;
                Some(LeaseToolGrant { id: id.as_str().to_string(), url: url.to_string(), version: None, usage: None })
            })
            .collect(),
    };
    let granted = |id: &str| tool_grants.iter().any(|grant| grant.id == id);
    // A tool prompt part is advertised only when the run holds that tool family.
    if options.tool_grants.is_some() {
        parts.retain(|part| match part {
            P::ToolPr => granted("pr.open"),
            P::ToolImage => granted("image.add"),
            P::ToolMemory => granted("memory.propose"),
            P::ToolPlanningPm | P::ToolPlanningBreakout => tool_grants.iter().any(|grant| grant.id.starts_with("planning.")),
            _ => true,
        });
    } else if surface == "workstream"
        && options.tools.is_some_and(|tools| tools.url(ToolGrantId::MemoryPropose).is_some())
        && !parts.contains(&P::ToolMemory)
    {
        parts.push(P::ToolMemory);
    }
    Some(LeaseChat {
        surface: lease.surface,
        prompt_parts: parts,
        tool_grants,
        instructions: options.instructions.clone().filter(|instructions| !instructions.is_empty()),
        workspace: lease.workspace,
        session: lease.session,
        context_file: lease.context_file.map(|(file, objective)| LeaseContextFile { file, objective }),
        output: lease.output,
        activity: lease.activity,
    })
}

pub fn surface_for_purpose(purpose: Option<LeasePurpose>) -> ChatSurface {
    match purpose {
        None => ChatSurface::Workstream,
        Some(LeasePurpose::Planning) => ChatSurface::Planning,
        Some(LeasePurpose::Breakout) => ChatSurface::Breakout,
        Some(LeasePurpose::Design) => ChatSurface::Design,
        Some(LeasePurpose::Supervisor) => ChatSurface::Supervisor,
        Some(LeasePurpose::Canvas) => ChatSurface::Canvas,
    }
}

pub fn purpose_for_surface(surface: ChatSurface) -> Option<LeasePurpose> {
    match surface {
        ChatSurface::Workstream => None,
        ChatSurface::Planning => Some(LeasePurpose::Planning),
        ChatSurface::Breakout => Some(LeasePurpose::Breakout),
        ChatSurface::Design => Some(LeasePurpose::Design),
        ChatSurface::Supervisor => Some(LeasePurpose::Supervisor),
        ChatSurface::Canvas => Some(LeasePurpose::Canvas),
    }
}

/// A lease's `chat`, derived from v1 fields when the control plane predates v2.
pub fn chat_for_lease(chat: Option<&LeaseChat>, purpose: Option<LeasePurpose>, conflict_fix: bool, tools: Option<&LeaseToolUrls>) -> LeaseChat {
    match chat {
        Some(chat) => chat.clone(),
        None => lease_chat(surface_for_purpose(purpose), &LeaseChatOptions { conflict_fix, tools, ..Default::default() }),
    }
}

#[contract]
pub enum LeaseMessageKind {
    Heartbeat,
    Event,
    Complete,
}

/// The `type` (and for v2, `surface`) on a lease message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeaseMessageHeader {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<String>,
}

fn legacy_prefix(surface: &str) -> Option<&'static str> {
    Some(match surface {
        "workstream" => "",
        // A canvas turn shares the planning turn store, so a v1 message about one is a planning message.
        "planning" | "breakout" | "canvas" => "planning.",
        "design" => "design.",
        "supervisor" => "supervisor.",
        _ => return None,
    })
}

fn agent_wire(name: &str) -> (Option<ChatSurface>, Option<String>) {
    if let Some(surface) = ChatSurface::from_wire(name) {
        return (Some(surface), Some(name.to_string()));
    }
    if name.contains('/') && name.chars().all(|char| char.is_ascii_lowercase() || char.is_ascii_digit() || char == '.' || char == '-' || char == '/') {
        return (None, Some(name.to_string()));
    }
    (None, None)
}

/// The header a worker puts on a lease message for a control plane speaking `protocol`.
pub fn lease_message_header(kind: LeaseMessageKind, surface: &str, protocol: i64) -> LeaseMessageHeader {
    if protocol >= 2 || legacy_prefix(surface).is_none() {
        LeaseMessageHeader { kind: kind.as_str().to_string(), surface: Some(surface.to_string()) }
    } else {
        LeaseMessageHeader { kind: format!("{}{}", legacy_prefix(surface).unwrap_or(""), kind.as_str()), surface: None }
    }
}

/// A lease message read in either protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseMessage {
    pub kind: LeaseMessageKind,
    /// A built-in surface. `None` when the message names a plugin node, or a name this build does not know.
    pub surface: Option<ChatSurface>,
    /// The built-in surface or the plugin node container id. `None` when the name is neither.
    pub agent: Option<String>,
    pub protocol: u8,
}

/// Read a lease message; `None` for messages that are not about a lease.
pub fn read_lease_message(kind: Option<&serde_json::Value>, surface: Option<&serde_json::Value>) -> Option<LeaseMessage> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| Regex::new(r"^(?:(planning|design|supervisor)\.)?(heartbeat|event|complete)$").unwrap());
    let text = crate::js::to_string(kind).unwrap_or_default();
    let captures = pattern.captures(&text)?;
    let kind = LeaseMessageKind::from_wire(captures.get(2)?.as_str())?;
    if let Some(prefix) = captures.get(1) {
        let (surface, agent) = agent_wire(prefix.as_str());
        return Some(LeaseMessage { kind, surface, agent, protocol: 1 });
    }
    match surface {
        None => {
            let (surface, agent) = agent_wire("workstream");
            Some(LeaseMessage { kind, surface, agent, protocol: 1 })
        }
        Some(value) => {
            let name = crate::js::to_string(Some(value)).unwrap_or_else(|| "null".to_string());
            let (surface, agent) = agent_wire(&name);
            Some(LeaseMessage { kind, surface, agent, protocol: 2 })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn surfaces_get_their_parts_and_tools() {
        let parts = |surface, conflict_fix| lease_chat(surface, &LeaseChatOptions { conflict_fix, ..Default::default() }).prompt_parts;
        use PromptPartId as P;
        assert_eq!(parts(ChatSurface::Workstream, false), vec![P::RulesWorktree, P::DesignHandoff, P::ToolPr, P::ToolImage, P::UiA2ui]);
        assert_eq!(
            parts(ChatSurface::Workstream, true),
            vec![P::RulesWorktree, P::RulesConflictFix, P::DesignHandoff, P::ToolPr, P::ToolImage, P::UiA2ui]
        );
        let tools = LeaseToolUrls {
            open_change_url: Some(None),
            image_url: Some(Some("http://img".into())),
            memory_url: Some(Some("http://mem".into())),
            ..Default::default()
        };
        let chat = lease_chat(ChatSurface::Workstream, &LeaseChatOptions { tools: Some(&tools), ..Default::default() });
        assert_eq!(chat.tool_grants.iter().map(|grant| grant.id.as_str()).collect::<Vec<_>>(), vec!["image.add", "memory.propose"]);
        assert_eq!(chat.prompt_parts.last(), Some(&P::ToolMemory));
    }

    #[test]
    fn lease_messages_read_both_protocols() {
        assert_eq!(serde_json::to_value(lease_message_header(LeaseMessageKind::Event, "breakout", 1)).unwrap(), json!({ "type": "planning.event" }));
        assert_eq!(
            serde_json::to_value(lease_message_header(LeaseMessageKind::Complete, "design", 2)).unwrap(),
            json!({ "type": "complete", "surface": "design" })
        );
        let read = read_lease_message(Some(&json!("design.heartbeat")), None).unwrap();
        assert_eq!((read.kind, read.surface, read.protocol), (LeaseMessageKind::Heartbeat, Some(ChatSurface::Design), 1));
        assert_eq!(read.agent.as_deref(), Some("design"));
        let plugin = read_lease_message(Some(&json!("event")), Some(&json!("acme.review/agent"))).unwrap();
        assert_eq!(plugin.surface, None);
        assert_eq!(plugin.agent.as_deref(), Some("acme.review/agent"));
        assert_eq!(read_lease_message(Some(&json!("event")), Some(&json!("nope"))).unwrap().surface, None);
        assert_eq!(read_lease_message(Some(&json!("event")), Some(&json!("nope"))).unwrap().agent, None);
        assert!(read_lease_message(Some(&json!("hello")), None).is_none());
    }

    fn grant_ids(chat: &LeaseChat) -> Vec<&str> {
        chat.tool_grants.iter().map(|grant| grant.id.as_str()).collect()
    }

    #[test]
    fn a_workstream_lease_grants_only_the_tools_it_has_an_endpoint_for() {
        let tools = LeaseToolUrls { open_change_url: Some(None), image_url: Some(Some("http://api/image".into())), ..Default::default() };
        let chat = lease_chat(ChatSurface::Workstream, &LeaseChatOptions { tools: Some(&tools), ..Default::default() });
        assert_eq!(serde_json::to_value(&chat.tool_grants).unwrap(), json!([{ "id": "image.add", "url": "http://api/image" }]));
        assert_eq!(chat.workspace, ChatWorkspace::GitWorktree);
        assert_eq!(chat.context_file, None);
        assert_eq!(chat.output, None);
        let design = lease_chat(ChatSurface::Design, &LeaseChatOptions { conflict_fix: true, ..Default::default() });
        assert_eq!(design.prompt_parts, vec![PromptPartId::RoleDesign]);
    }

    #[test]
    fn a_breakout_refines_but_does_not_plan_or_configure_and_the_pm_does_both() {
        let tools = LeaseToolUrls { open_change_url: Some(None), image_url: Some(Some(String::new())), planning_url: Some(Some("http://api/planning/tools".into())), ..Default::default() };
        let options = LeaseChatOptions { tools: Some(&tools), ..Default::default() };
        let planning = lease_chat(ChatSurface::Planning, &options);
        assert_eq!(
            grant_ids(&planning),
            vec!["planning.context", "planning.focus", "planning.action", "planning.plan", "planning.refine", "planning.note", "planning.config", "planning.memory", "planning.initiative", "planning.ask"]
        );
        assert_eq!(
            grant_ids(&lease_chat(ChatSurface::Breakout, &options)),
            vec!["planning.context", "planning.focus", "planning.action", "planning.refine", "planning.note", "planning.memory"]
        );
        assert_eq!(planning.context_file.map(|file| file.file).as_deref(), Some("project-context.txt"));
    }

    #[test]
    fn shared_library_grants_replace_the_defaults_and_keep_their_version() {
        let tools = LeaseToolUrls { open_change_url: Some(Some("http://api/pr".into())), image_url: Some(Some("http://api/image".into())), ..Default::default() };
        let grant = LeaseToolGrant { id: "image.add".into(), url: "http://api/image".into(), version: Some(4), usage: None };
        let chat = lease_chat(ChatSurface::Workstream, &LeaseChatOptions { tools: Some(&tools), tool_grants: Some(vec![grant.clone()]), ..Default::default() });
        assert_eq!(chat.tool_grants, vec![grant]);
        // The prompt advertises only the granted verb.
        assert!(chat.prompt_parts.contains(&PromptPartId::ToolImage));
        assert!(!chat.prompt_parts.contains(&PromptPartId::ToolPr));
    }

    #[test]
    fn design_and_supervisor_leases_declare_their_files_and_have_no_tools() {
        let design = lease_chat(ChatSurface::Design, &LeaseChatOptions::default());
        assert!(design.tool_grants.is_empty());
        assert_eq!(design.context_file.map(|file| file.file).as_deref(), Some("design-context.txt"));
        assert_eq!(serde_json::to_value(&design.output).unwrap(), json!({ "kind": "json-file", "file": "design-artifact.json", "maxBytes": 3 * 1024 * 1024 }));
        let tools = LeaseToolUrls {
            open_change_url: Some(Some("http://api/pr".into())),
            image_url: Some(Some("http://api/image".into())),
            planning_url: Some(Some("http://api/planning/tools".into())),
            ..Default::default()
        };
        let supervisor = lease_chat(ChatSurface::Supervisor, &LeaseChatOptions { tools: Some(&tools), ..Default::default() });
        assert!(supervisor.tool_grants.is_empty());
        assert_eq!(supervisor.prompt_parts, vec![PromptPartId::RoleSupervisor, PromptPartId::UiA2ui]);
        assert_eq!(supervisor.workspace, ChatWorkspace::Scratch);
        assert_eq!(supervisor.context_file.map(|file| file.file).as_deref(), Some("portfolio-context.txt"));
    }

    #[test]
    fn a_v1_lease_without_chat_derives_what_a_v2_control_plane_sends() {
        let tools = LeaseToolUrls { open_change_url: Some(Some("http://api/pr".into())), image_url: Some(Some("http://api/image".into())), ..Default::default() };
        assert_eq!(
            chat_for_lease(None, None, true, Some(&tools)),
            lease_chat(ChatSurface::Workstream, &LeaseChatOptions { tools: Some(&tools), conflict_fix: true, ..Default::default() })
        );
        assert_eq!(
            chat_for_lease(None, Some(LeasePurpose::Breakout), false, Some(&tools)),
            lease_chat(ChatSurface::Breakout, &LeaseChatOptions { tools: Some(&tools), ..Default::default() })
        );
        let sent = lease_chat(ChatSurface::Planning, &LeaseChatOptions::default());
        assert_eq!(chat_for_lease(Some(&sent), Some(LeasePurpose::Design), false, None), sent);
    }

    #[test]
    fn lease_message_headers_and_reads_cover_every_surface() {
        let header = |kind, surface, protocol| serde_json::to_value(lease_message_header(kind, surface, protocol)).unwrap();
        assert_eq!(header(LeaseMessageKind::Complete, "design", 1), json!({ "type": "design.complete" }));
        assert_eq!(header(LeaseMessageKind::Heartbeat, "workstream", 1), json!({ "type": "heartbeat" }));
        assert_eq!(header(LeaseMessageKind::Event, "breakout", 2), json!({ "type": "event", "surface": "breakout" }));
        let read = |kind: serde_json::Value, surface: Option<serde_json::Value>| {
            let message = read_lease_message(Some(&kind), surface.as_ref()).unwrap();
            (message.kind, message.surface, message.agent, message.protocol)
        };
        assert_eq!(read(json!("heartbeat"), None), (LeaseMessageKind::Heartbeat, Some(ChatSurface::Workstream), Some("workstream".into()), 1));
        assert_eq!(read(json!("planning.event"), None), (LeaseMessageKind::Event, Some(ChatSurface::Planning), Some("planning".into()), 1));
        assert_eq!(read(json!("complete"), Some(json!("design"))), (LeaseMessageKind::Complete, Some(ChatSurface::Design), Some("design".into()), 2));
        assert_eq!(read(json!("complete"), Some(json!("supervisor"))), (LeaseMessageKind::Complete, Some(ChatSurface::Supervisor), Some("supervisor".into()), 2));
        assert!(read_lease_message(Some(&json!("planning.hello")), None).is_none());
    }

    #[test]
    fn an_unusable_output_file_is_told_apart_from_a_failed_turn() {
        let error = output_unusable("discovery.json is not valid JSON (trailing comma at line 3 column 1).");
        assert_eq!(output_unusable_in(&format!("lease failed: {error}")), Some("discovery.json is not valid JSON (trailing comma at line 3 column 1)."));
        assert_eq!(output_unusable_in("the harness exited with status 1"), None);
        assert_eq!(output_unusable_in(&output_unusable(" ")), None);
    }

    #[test]
    fn the_voice_lease_swaps_the_supervisor_role_for_the_voice_role_with_its_context_inline() {
        let chat = lease_chat(ChatSurface::Supervisor, &LeaseChatOptions { voice: true, ..Default::default() });
        assert_eq!(chat.prompt_parts, vec![PromptPartId::RoleVoice]);
        assert_eq!(chat.context_file, None, "the context is inline in the objective");
    }
}
