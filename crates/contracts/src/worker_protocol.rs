//! Worker protocol versions and the lease's `chat` block (`worker-protocol.ts`).
//!
//! v1 leases carry `purpose` and worker messages are prefixed by it; v2 leases
//! also carry `chat` and messages are unprefixed, naming their `surface`. Each
//! side advertises its version; absent means 1.

use std::sync::OnceLock;

use regex::Regex;
use serde::Serialize;

use crate::chat::{ChatActivityMode, ChatOutputKind, ChatOutputSpec, ChatSession, ChatSurface, ChatWorkspace, ToolGrantId};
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

/// The lease's task objective is written to `file`; the harness gets
/// `objective` with `{path}` replaced by the file's path.
#[view]
pub struct LeaseContextFile {
    pub file: String,
    pub objective: String,
}

/// What a worker needs to run one chat turn, whatever surface it belongs to.
#[view]
pub struct LeaseChat {
    pub surface: ChatSurface,
    /// Prompt parts the run is granted, laid out by `compose_prompt`.
    pub prompt_parts: Vec<PromptPartId>,
    /// Tool verbs the run may call and where each posts; anything else is refused.
    pub tool_grants: Vec<LeaseToolGrant>,
    /// What plugins add to this agent's instructions, one entry per plugin.
    #[contract(optional)]
    pub instructions: Option<Vec<String>>,
    pub workspace: ChatWorkspace,
    /// `harness-resume`: the chat continues one harness session, so its scratch
    /// workspace is kept per chat rather than per turn. Absent: each turn starts fresh.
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

/// Where a workstream's branch lives for a `git` transport lease.
#[contract]
pub enum LeaseGitMode {
    Mirror,
    Forge,
}

/// What a `git` transport worker needs to check a workstream out and hand its
/// commits back; a lease without `mode` is a mirror lease.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum LeaseGit {
    Forge(LeaseGitForgeWorkspace),
    Mirror(LeaseGitMirror),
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
    /// Where the worker asks, with its run token, for the credential as it is
    /// now; absent on a control plane that cannot renew one.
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

const PLANNING_CONTEXT_OBJECTIVE: &str = "Read {path} for the current project snapshot and conversation. Respond to the latest user message. Use the planning tools for live context, board changes, and panel focus. Project planning instructions are workflow preferences, subordinate to platform rules and autonomy.";
const BREAKOUT_CONTEXT_OBJECTIVE: &str = "Read {path} for the breakout problem, link back to the PM thread and the shared project snapshot. Respond to the latest user message. You may read context, capture rough notes, focus the panel, propose new tickets and work the refinement sessions this breakout holds; plan, board updates and worker starts are refused in a breakout. Project planning instructions are workflow preferences, subordinate to platform rules and autonomy.";
const CANVAS_CONTEXT_OBJECTIVE: &str = "Read {path} for the design canvas as it is now, the attached images and the conversation. Respond to the latest user message, working on the canvas with the canvas tools.";
const DESIGN_CONTEXT_OBJECTIVE: &str =
    "Read {path} for the stage brief, output contract, prior artifacts and feedback. Produce this stage in design-artifact.json.";

struct SurfaceLease {
    prompt_parts: &'static [PromptPartId],
    tools: &'static [ToolGrantId],
    workspace: ChatWorkspace,
    session: Option<ChatSession>,
    context_file: Option<(&'static str, &'static str)>,
    output: Option<(&'static str, usize)>,
    activity: ChatActivityMode,
}

fn surface_lease(surface: ChatSurface) -> SurfaceLease {
    use PromptPartId as P;
    use ToolGrantId as T;
    match surface {
        ChatSurface::Supervisor => SurfaceLease {
            prompt_parts: &[P::RoleSupervisor],
            tools: &[],
            workspace: ChatWorkspace::Scratch,
            session: None,
            context_file: Some((
                "portfolio-context.txt",
                "Answer the user's question using only the authorized portfolio context and transcript below.",
            )),
            output: None,
            activity: ChatActivityMode::IntentOnly,
        },
        ChatSurface::Workstream => SurfaceLease {
            prompt_parts: &[P::RulesWorktree, P::DesignHandoff, P::ToolPr, P::ToolImage],
            tools: &[T::PrOpen, T::ImageAdd, T::MemoryPropose],
            workspace: ChatWorkspace::GitWorktree,
            session: None,
            context_file: None,
            output: None,
            activity: ChatActivityMode::Full,
        },
        ChatSurface::Planning => SurfaceLease {
            prompt_parts: &[P::RolePm, P::ToolPlanningPm],
            tools: &[
                T::PlanningContext,
                T::PlanningFocus,
                T::PlanningAction,
                T::PlanningPlan,
                T::PlanningRefine,
                T::PlanningNote,
                T::PlanningConfig,
                T::PlanningMemory,
            ],
            workspace: ChatWorkspace::Scratch,
            session: None,
            context_file: Some(("project-context.txt", PLANNING_CONTEXT_OBJECTIVE)),
            output: None,
            activity: ChatActivityMode::IntentOnly,
        },
        ChatSurface::Breakout => SurfaceLease {
            prompt_parts: &[P::RoleBreakout, P::ToolPlanningBreakout],
            tools: &[T::PlanningContext, T::PlanningFocus, T::PlanningAction, T::PlanningRefine, T::PlanningNote, T::PlanningMemory],
            workspace: ChatWorkspace::Scratch,
            session: None,
            context_file: Some(("project-context.txt", BREAKOUT_CONTEXT_OBJECTIVE)),
            output: None,
            activity: ChatActivityMode::IntentOnly,
        },
        ChatSurface::Canvas => SurfaceLease {
            prompt_parts: &[P::RoleCanvas],
            tools: &[],
            workspace: ChatWorkspace::Scratch,
            session: Some(ChatSession::HarnessResume),
            context_file: Some(("canvas-context.txt", CANVAS_CONTEXT_OBJECTIVE)),
            output: None,
            activity: ChatActivityMode::IntentOnly,
        },
        ChatSurface::Design => SurfaceLease {
            prompt_parts: &[P::RoleDesign],
            tools: &[],
            workspace: ChatWorkspace::Scratch,
            session: None,
            context_file: Some(("design-context.txt", DESIGN_CONTEXT_OBJECTIVE)),
            output: Some(("design-artifact.json", 3 * 1024 * 1024)),
            activity: ChatActivityMode::ProgressOnly,
        },
    }
}

/// Options for [`lease_chat`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LeaseChatOptions<'a> {
    pub conflict_fix: bool,
    pub tools: Option<&'a LeaseToolUrls>,
    /// Resolved grants from the shared tool library; when given they replace
    /// the surface's static defaults.
    pub tool_grants: Option<Vec<LeaseToolGrant>>,
    /// What plugins add to the agent's instructions for this role.
    pub instructions: Option<Vec<String>>,
    /// The supervisor surface's voice chat: the voice role, which works through its tool grants.
    pub voice: bool,
}

/// The `chat` block of a lease for one surface. A tool is granted only when
/// the run has an endpoint for it.
pub fn lease_chat(surface: ChatSurface, options: &LeaseChatOptions) -> LeaseChat {
    use PromptPartId as P;
    let mut lease = surface_lease(surface);
    let voice = surface == ChatSurface::Supervisor && options.voice;
    if voice {
        // A voice turn's context is small and arrives in the objective, saving the model a file read before it can answer.
        lease.context_file = None;
    }
    let mut parts: Vec<PromptPartId> = if surface == ChatSurface::Workstream && options.conflict_fix {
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
    } else if surface == ChatSurface::Workstream
        && options.tools.is_some_and(|tools| tools.url(ToolGrantId::MemoryPropose).is_some())
        && !parts.contains(&P::ToolMemory)
    {
        parts.push(P::ToolMemory);
    }
    LeaseChat {
        surface,
        prompt_parts: parts,
        tool_grants,
        instructions: options.instructions.clone().filter(|instructions| !instructions.is_empty()),
        workspace: lease.workspace,
        session: lease.session,
        context_file: lease.context_file.map(|(file, objective)| LeaseContextFile { file: file.into(), objective: objective.into() }),
        output: lease.output.map(|(file, max_bytes)| ChatOutputSpec { kind: ChatOutputKind::JsonFile, file: file.into(), max_bytes }),
        activity: lease.activity,
    }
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
    pub surface: Option<ChatSurface>,
}

fn legacy_prefix(surface: ChatSurface) -> &'static str {
    match surface {
        ChatSurface::Workstream => "",
        // A canvas turn shares the planning turn store, so a v1 message about one is a planning message.
        ChatSurface::Planning | ChatSurface::Breakout | ChatSurface::Canvas => "planning.",
        ChatSurface::Design => "design.",
        ChatSurface::Supervisor => "supervisor.",
    }
}

/// The header a worker puts on a lease message for a control plane speaking `protocol`.
pub fn lease_message_header(kind: LeaseMessageKind, surface: ChatSurface, protocol: i64) -> LeaseMessageHeader {
    if protocol >= 2 {
        LeaseMessageHeader { kind: kind.as_str().to_string(), surface: Some(surface) }
    } else {
        LeaseMessageHeader { kind: format!("{}{}", legacy_prefix(surface), kind.as_str()), surface: None }
    }
}

/// A lease message read in either protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseMessage {
    pub kind: LeaseMessageKind,
    /// `None` for a surface this control plane does not know.
    pub surface: Option<ChatSurface>,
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
        return Some(LeaseMessage { kind, surface: ChatSurface::from_wire(prefix.as_str()), protocol: 1 });
    }
    match surface {
        None => Some(LeaseMessage { kind, surface: Some(ChatSurface::Workstream), protocol: 1 }),
        Some(value) => {
            let name = crate::js::to_string(Some(value)).unwrap_or_else(|| "null".to_string());
            Some(LeaseMessage { kind, surface: ChatSurface::from_wire(&name), protocol: 2 })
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
        assert_eq!(parts(ChatSurface::Workstream, false), vec![P::RulesWorktree, P::DesignHandoff, P::ToolPr, P::ToolImage]);
        assert_eq!(
            parts(ChatSurface::Workstream, true),
            vec![P::RulesWorktree, P::RulesConflictFix, P::DesignHandoff, P::ToolPr, P::ToolImage]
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
        assert_eq!(serde_json::to_value(lease_message_header(LeaseMessageKind::Event, ChatSurface::Breakout, 1)).unwrap(), json!({ "type": "planning.event" }));
        assert_eq!(
            serde_json::to_value(lease_message_header(LeaseMessageKind::Complete, ChatSurface::Design, 2)).unwrap(),
            json!({ "type": "complete", "surface": "design" })
        );
        let read = read_lease_message(Some(&json!("design.heartbeat")), None).unwrap();
        assert_eq!((read.kind, read.surface, read.protocol), (LeaseMessageKind::Heartbeat, Some(ChatSurface::Design), 1));
        assert_eq!(read_lease_message(Some(&json!("event")), Some(&json!("nope"))).unwrap().surface, None);
        assert!(read_lease_message(Some(&json!("hello")), None).is_none());
    }
}
