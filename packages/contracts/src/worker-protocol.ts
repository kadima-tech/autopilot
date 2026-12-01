import type { ChatSurface, ToolGrantId } from "./chat";
import type { PromptPartId } from "./prompt-parts";
import type { LeaseToolGrant } from "./tools";
import type { SealedBoxEnvelope } from "./harness-credentials";
import { containerForSurface, leaseTemplate } from "./workflow-events";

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
  /**
   * A built-in chat surface, or a plugin node container id (`<plugin>/<contribution>`).
   * Built-in turns keep the surface name the worker protocol already uses.
   */
  surface: string;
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
  "planning.initiative": "planningUrl",
  "planning.ask": "planningUrl",
  "memory.propose": "memoryUrl",
};

/**
 * The `chat` block of a lease for one surface or plugin node.
 *
 * The container catalog is the only table. A tool is granted only when the
 * run has an endpoint for it, so a repository without a review remote gets
 * no `pr.open`. `surface` is a built-in chat surface or a node container id.
 */
export function leaseChat(
  surface: ChatSurface | (string & {}),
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
  const container = containerForSurface(surface);
  if (!container) throw new Error(`No node container for "${surface}". A plugin node registers one; it is not a chat surface enum entry.`);
  const template = leaseTemplate(container);
  const grantable = template.tools;
  const promptParts = template.prompt;
  const lease = {
    surface: template.surface,
    workspace: template.workspace,
    ...(template.contextFile ? { contextFile: template.contextFile } : {}),
    activity: template.activity,
    ...(template.output ? { output: template.output } : {}),
    ...(template.session ? { session: template.session } : {}),
  };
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
export function leaseMessageHeader(kind: LeaseMessageKind, surface: string, protocol: number): { type: string; surface?: string } {
  if (protocol >= 2 || !(surface in LEGACY_PREFIX)) return { type: kind, surface };
  return { type: `${LEGACY_PREFIX[surface as ChatSurface]}${kind}` };
}

const BUILTIN_SURFACES = ["workstream", "planning", "breakout", "design", "supervisor", "canvas"];

function agentWire(value: unknown): { surface: ChatSurface | null; agent: string | null } {
  const wire = String(value ?? "");
  if (BUILTIN_SURFACES.includes(wire)) return { surface: wire as ChatSurface, agent: wire };
  if (/^[a-z0-9.-]+\/[a-z0-9.-]+$/.test(wire)) return { surface: null, agent: wire };
  return { surface: null, agent: null };
}

/**
 * Read a lease message in either protocol.
 *
 * A v1 prefix fixes the surface family (`planning.*` covers planning and
 * breakout, which share one turn store). A v2 message names its agent: a
 * built-in surface, or a plugin node container id. `surface` is null when
 * the name is not one of the six built-ins; `agent` is null when it is not
 * a container id either.
 */
export function readLeaseMessage(msg: { type?: unknown; surface?: unknown }): { kind: LeaseMessageKind; surface: ChatSurface | null; agent: string | null; protocol: 1 | 2 } | null {
  const match = /^(?:(planning|design|supervisor)\.)?(heartbeat|event|complete)$/.exec(String(msg.type ?? ""));
  if (!match) return null;
  const kind = match[2] as LeaseMessageKind;
  if (match[1]) return { kind, ...agentWire(match[1]), protocol: 1 };
  if (msg.surface === undefined) return { kind, ...agentWire("workstream"), protocol: 1 };
  return { kind, ...agentWire(msg.surface), protocol: 2 };
}
