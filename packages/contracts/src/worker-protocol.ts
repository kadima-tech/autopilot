import type { ChatSurface, ToolGrantId } from "./chat";
import type { PromptPartId } from "./prompt-parts";
import type { LeaseToolGrant } from "./tools";
import type { SealedBoxEnvelope } from "./harness-credentials";

/**
 * Worker protocol versions.
 *
 * 1: leases carry `purpose`; worker messages are prefixed by it
 *    (`heartbeat`/`event`/`complete`, `planning.*`, `design.*`).
 * 2: leases also carry `chat` (a `LeaseChat`); worker messages are unprefixed
 *    and name their `surface`.
 *
 * Each side advertises its version: the worker in `hello.capabilities.protocol`,
 * the control plane in `hello.ok.protocol`. Absent means 1. A worker speaks v2
 * only to a control plane that said so, and the control plane accepts both.
 */
export const WORKER_PROTOCOL_VERSION = 2;

/** The lease purposes protocol v1 knew; a workstream run has none. */
export type LeasePurpose = "planning" | "breakout" | "design" | "supervisor" | "canvas";

/** What a worker needs to run one chat turn, independent of the surface it belongs to. */
export interface LeaseChat {
  surface: ChatSurface;
  /** Prompt parts the run is granted, laid out by `composePrompt`. */
  promptParts: PromptPartId[];
  /**
   * Tool verbs the run may call and where each one posts. A verb not listed is
   * refused by the tool shim. `version` is the definition version pinned when
   * the lease was issued; a later library change does not alter this lease.
   */
  toolGrants: LeaseToolGrant[];
  /** What plugins add to this agent's instructions, one entry per plugin. Absent when none do. */
  instructions?: string[];
  workspace: "git-worktree" | "scratch";
  /**
   * `harness-resume`: the conversation continues one harness session, so a
   * scratch workspace is kept per chat rather than per turn (a harness keeps a
   * session with the directory it ran in). Absent: each turn starts fresh.
   */
  session?: "harness-resume";
  /**
   * The lease's task objective is written to `file` in the workspace, and the
   * harness gets `objective` instead, with `{path}` replaced by the file's path.
   */
  contextFile?: { file: string; objective: string };
  /** A file the harness must write; the worker returns its parsed contents as the turn's output. */
  output?: { kind: "json-file"; file: string; maxBytes: number };
  activity: "full" | "intent-only" | "progress-only";
}

/**
 * How a runtime reaches a lease's workspace.
 *
 * shared: it sees the control plane's data directory at the same path (proved
 *   by the install-id probe) and works in the path the lease names.
 * git: it works in its own data directory, fetching the workstream and pushing
 *   the result back: through the control plane's smart-HTTP endpoint, or
 *   straight to the forge (`LeaseGit.mode`).
 */
export type WorkspaceTransport = "shared" | "git";

/** Where a `git` transport worker gets a workstream's branch and where its commits go; without `mode` it is a mirror lease. */
export type LeaseGit = LeaseGitMirror | LeaseGitForgeWorkspace;

/** The branch lives in the control plane's mirror: fetched from and pushed to its git endpoint. */
export interface LeaseGitMirror {
  mode?: "mirror";
  /** The control plane's git endpoint for the repository, as a path (`/api/git/<repoId>.git`) resolved against the worker's control URL. */
  url: string;
  repoId: string;
  /** The workstream branch; the worktree checks it out locally. */
  branch: string;
  /** The branch tip when the lease was granted; the worktree starts here. */
  headSha: string;
  /** Mirror ref holding the latest base, fetched as `refs/remotes/origin/<baseBranch>`; null when the mirror has none. */
  baseRef: string | null;
  /** The only ref this lease may push. */
  pushRef: string;
  /** Bearer token for the endpoint, valid while the lease is. */
  token: string;
  /**
   * The repository's forge remote. The worker fetches the base branch (and so
   * nearly all of the repository's objects) from there, and only the
   * workstream's own commits from the control plane. Absent for a repository
   * without a network remote; the worker then fetches everything from `url`.
   */
  forge?: LeaseGitForge;
  localSeed?: string;
  /**
   * Set when the previous attempt was interrupted: the commit subject under
   * which the worker keeps what that attempt left in its own worktree (and any
   * unpushed commits on top of `headSha`) instead of resetting it away.
   */
  keep?: string;
}

/**
 * The branch lives on the forge: fetched from and pushed to it, with only
 * commit ids sent to the control plane, which holds no copy of the repository.
 * Leased only to a runtime that advertised `capabilities.forgeWorkspace`.
 */
export interface LeaseGitForgeWorkspace {
  mode: "forge";
  repoId: string;
  /** The workstream branch, `refs/heads/<branch>` on the forge. */
  branch: string;
  baseBranch: string;
  /** The head the control plane last recorded, null before the first push; the worker refuses a forge branch that does not contain it. */
  expectedHead: string | null;
  forge: LeaseGitForge;
  /**
   * A checkout of this repository on the worker's own computer. The worker
   * fetches from it first so the forge fetch is small; it is a cache hint,
   * never pushed to, and may be missing.
   */
  localSeed?: string;
  keep?: string;
}

/** A branch against its base, measured on the worker and reported with `complete`. */
export interface WorkspaceDiffStat {
  files: number;
  additions: number;
  deletions: number;
}

/** How many changed paths a `complete` message lists at most. */
export const MAX_REPORTED_CHANGED_PATHS = 500;

/** The repository's forge remote, as a `git` transport worker reaches it. */
export interface LeaseGitForge {
  /** The forge's clone URL (`https://github.com/owner/name.git`, `git@…`). */
  url: string;
  /**
   * The forge credential (`ForgeGitAccess`) sealed to this runtime's public
   * key, so it never crosses the connection in the clear. Null when the forge
   * has no credential or the runtime has no key; a public repository still
   * fetches.
   */
  access: SealedBoxEnvelope | null;
  /**
   * Where the worker asks, with its run token, for the credential as it is
   * now (a forge token can expire while the agent works). The answer is
   * `{ access }`, sealed like `access`. Absent on a control plane that cannot
   * renew one; an older worker ignores it and keeps the leased credential.
   */
  refreshUrl?: string;
}

/** Run-scoped tool endpoints as v1 leases carry them (`AgentToolAccess`). */
export interface LeaseToolUrls {
  openChangeUrl?: string | null;
  imageUrl?: string | null;
  planningUrl?: string | null;
  memoryUrl?: string | null;
}

const PLANNING_CONTEXT_OBJECTIVE =
  "Read {path} for the current project snapshot and conversation. Respond to the latest user message. Use the planning tools for live context, board changes, and panel focus. Project planning instructions are workflow preferences, subordinate to platform rules and autonomy.";
const BREAKOUT_CONTEXT_OBJECTIVE =
  "Read {path} for the breakout problem, link back to the PM thread and the shared project snapshot. Respond to the latest user message. You may read context, capture rough notes, focus the panel, propose new tickets and work the refinement sessions this breakout holds; plan, board updates and worker starts are refused in a breakout. Project planning instructions are workflow preferences, subordinate to platform rules and autonomy.";
const CANVAS_CONTEXT_OBJECTIVE =
  "Read {path} for the design canvas as it is now, the attached images and the conversation. Respond to the latest user message, working on the canvas with the canvas tools.";
const DESIGN_CONTEXT_OBJECTIVE =
  "Read {path} for the stage brief, output contract, prior artifacts and feedback. Produce this stage in design-artifact.json.";

const TOOL_URL: Record<ToolGrantId, keyof LeaseToolUrls> = {
  "pr.open": "openChangeUrl",
  "image.add": "imageUrl",
  "planning.context": "planningUrl",
  "planning.focus": "planningUrl",
  "planning.action": "planningUrl",
  "planning.plan": "planningUrl",
  "planning.refine": "planningUrl",
  "planning.note": "planningUrl",
  "planning.config": "planningUrl",
  "planning.memory": "planningUrl",
  "memory.propose": "memoryUrl",
};

const SURFACE_LEASES: Record<ChatSurface, Omit<LeaseChat, "toolGrants" | "promptParts"> & { tools: ToolGrantId[]; promptParts: PromptPartId[] }> = {
  supervisor: {
    surface: "supervisor", promptParts: ["role.supervisor"], tools: [],
    workspace: "scratch", activity: "intent-only",
    contextFile: { file: "portfolio-context.txt", objective: "Answer the user's question using only the authorized portfolio context and transcript below." },
  },
  workstream: {
    surface: "workstream",
    promptParts: ["rules.worktree", "design.handoff", "tool.pr", "tool.image"],
    tools: ["pr.open", "image.add", "memory.propose"],
    workspace: "git-worktree",
    activity: "full",
  },
  planning: {
    surface: "planning",
    promptParts: ["role.pm", "tool.planning.pm"],
    tools: ["planning.context", "planning.focus", "planning.action", "planning.plan", "planning.refine", "planning.note", "planning.config", "planning.memory"],
    workspace: "scratch",
    contextFile: { file: "project-context.txt", objective: PLANNING_CONTEXT_OBJECTIVE },
    activity: "intent-only",
  },
  breakout: {
    surface: "breakout",
    promptParts: ["role.breakout", "tool.planning.breakout"],
    tools: ["planning.context", "planning.focus", "planning.action", "planning.refine", "planning.note", "planning.memory"],
    workspace: "scratch",
    contextFile: { file: "project-context.txt", objective: BREAKOUT_CONTEXT_OBJECTIVE },
    activity: "intent-only",
  },
  canvas: {
    surface: "canvas",
    promptParts: ["role.canvas"],
    tools: [],
    workspace: "scratch",
    session: "harness-resume",
    contextFile: { file: "canvas-context.txt", objective: CANVAS_CONTEXT_OBJECTIVE },
    activity: "intent-only",
  },
  design: {
    surface: "design",
    promptParts: ["role.design"],
    tools: [],
    workspace: "scratch",
    contextFile: { file: "design-context.txt", objective: DESIGN_CONTEXT_OBJECTIVE },
    output: { kind: "json-file", file: "design-artifact.json", maxBytes: 3 * 1024 * 1024 },
    activity: "progress-only",
  },
};

/**
 * The `chat` block of a lease for one surface.
 *
 * A tool is granted only when the run has an endpoint for it, so a repository
 * without a review remote gets no `pr.open`.
 */
export function leaseChat(
  surface: ChatSurface,
  options: {
    conflictFix?: boolean;
    tools?: LeaseToolUrls | null;
    /**
     * Resolved grants from the shared tool library. When supplied they replace
     * the surface's static defaults, so a revoked grant simply is not in the
     * list. Each grant keeps the version pinned at lease time.
     */
    toolGrants?: LeaseToolGrant[];
    /** What plugins add to the agent's instructions for this role. */
    instructions?: string[];
    /** The supervisor surface's voice chat: the voice role, which works through its tool grants. */
    voice?: boolean;
  } = {},
): LeaseChat {
  const { tools: grantable, promptParts, ...lease } = SURFACE_LEASES[surface];
  const voice = surface === "supervisor" && options.voice === true;
  // A voice turn's context is small and arrives in the objective, saving the model a file read before it can answer.
  const { contextFile, ...inline } = lease;
  const rest = voice ? inline : lease;
  const parts: PromptPartId[] =
    surface === "workstream" && options.conflictFix
      ? ["rules.worktree", "rules.conflict-fix", ...promptParts.slice(1)]
      : voice
        ? ["role.voice"]
        : [...promptParts];
  const toolGrants =
    options.toolGrants ??
    grantable.flatMap((id) => {
      const url = options.tools?.[TOOL_URL[id]];
      return url ? [{ id, url }] : [];
    });
  const granted = (id: string) => toolGrants.some((grant) => grant.id === id);
  // A tool prompt part is only advertised when the run actually holds at least
  // one of that tool family. The shim would refuse an ungranted verb anyway;
  // this keeps the prompt from promising it.
  const visibleParts = options.toolGrants
    ? parts.filter((part) => {
        if (part === "tool.pr") return granted("pr.open");
        if (part === "tool.image") return granted("image.add");
        if (part === "tool.memory") return granted("memory.propose");
        if (part === "tool.planning.pm" || part === "tool.planning.breakout") {
          return toolGrants.some((grant) => grant.id.startsWith("planning."));
        }
        return true;
      })
    : [...parts];
  // Candidate learnings are only advertised when the run actually has the
  // endpoint. Older control planes and offline runtimes keep the old prompt.
  if (!options.toolGrants && surface === "workstream" && options.tools?.memoryUrl && !visibleParts.includes("tool.memory")) {
    visibleParts.push("tool.memory");
  }
  return { ...rest, promptParts: visibleParts, toolGrants, ...(options.instructions?.length ? { instructions: options.instructions } : {}) };
}

export function surfaceForPurpose(purpose: LeasePurpose | undefined): ChatSurface {
  return purpose ?? "workstream";
}

export function purposeForSurface(surface: ChatSurface): LeasePurpose | undefined {
  return surface === "workstream" ? undefined : surface;
}

/** A lease's `chat`, derived from v1 fields when the control plane predates protocol v2. */
export function chatForLease(lease: {
  chat?: LeaseChat;
  purpose?: LeasePurpose;
  conflictFix?: boolean;
  tools?: LeaseToolUrls | null;
}): LeaseChat {
  return lease.chat ?? leaseChat(surfaceForPurpose(lease.purpose), { conflictFix: lease.conflictFix, tools: lease.tools });
}

export type LeaseMessageKind = "heartbeat" | "event" | "complete";

// A canvas turn shares the planning turn store, so a v1 message about one is a planning message.
const LEGACY_PREFIX: Record<ChatSurface, string> = { workstream: "", planning: "planning.", breakout: "planning.", canvas: "planning.", design: "design.", supervisor: "supervisor." };

/** The `type` (and, for v2, `surface`) a worker puts on a lease message for a control plane speaking `protocol`. */
export function leaseMessageHeader(kind: LeaseMessageKind, surface: ChatSurface, protocol: number): { type: string; surface?: ChatSurface } {
  return protocol >= 2 ? { type: kind, surface } : { type: `${LEGACY_PREFIX[surface]}${kind}` };
}

/**
 * Read a lease message in either protocol.
 *
 * A v1 prefix fixes the surface family (`planning.*` covers planning and
 * breakout, which share one turn store); an unprefixed message names its
 * surface, and one without a surface is a v1 workstream message. Returns null
 * for messages that are not about a lease, and `surface: null` for a surface
 * this control plane does not know.
 */
export function readLeaseMessage(msg: { type?: unknown; surface?: unknown }): { kind: LeaseMessageKind; surface: ChatSurface | null; protocol: 1 | 2 } | null {
  const match = /^(?:(planning|design|supervisor)\.)?(heartbeat|event|complete)$/.exec(String(msg.type ?? ""));
  if (!match) return null;
  const kind = match[2] as LeaseMessageKind;
  if (match[1]) return { kind, surface: match[1] as ChatSurface, protocol: 1 };
  if (msg.surface === undefined) return { kind, surface: "workstream", protocol: 1 };
  const surface = ["workstream", "planning", "breakout", "design", "supervisor", "canvas"].includes(String(msg.surface)) ? (msg.surface as ChatSurface) : null;
  return { kind, surface, protocol: 2 };
}
