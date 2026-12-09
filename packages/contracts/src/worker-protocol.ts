import type { SealedBoxEnvelope } from "./harness-credentials";
import type { PromptPartId } from "./prompt-parts";
import type { LeaseToolGrant } from "./tools";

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

export type LeaseMessageKind = "heartbeat" | "event" | "complete";
