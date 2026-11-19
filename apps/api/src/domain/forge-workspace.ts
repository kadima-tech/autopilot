import { MAX_REPORTED_CHANGED_PATHS, type WorkspaceDiffStat, type WorkspaceTransport } from "@autopilot/contracts";
import type { BranchComparison } from "./providers/types";

/**
 * Where a workstream's branch lives.
 *
 * forge: on the repository's forge. The worker fetches it from there and
 *   pushes it back; the control plane keeps the branch name and `head_sha`
 *   and never clones, checks out, packs or diffs the repository.
 * mirror: in the control plane's bare mirror, with a checkout beside it.
 */
export type WorkspaceMode = "forge" | "mirror";

/** A workstream's mode, or null while no runtime has claimed it. */
export function fixedWorkspaceMode(ws: { workspace_mode?: unknown; repo_ready?: unknown }): WorkspaceMode | null {
  if (ws.workspace_mode === "forge" || ws.workspace_mode === "mirror") return ws.workspace_mode;
  // Prepared with no mode recorded (before modes existed, or imported): the branch is in the mirror and nowhere else.
  return ws.repo_ready === true ? "mirror" : null;
}

export interface WorkspaceClaimInput {
  fixed: WorkspaceMode | null;
  transport: WorkspaceTransport;
  /** The runtime advertised `capabilities.forgeWorkspace`. */
  forgeWorkspace: boolean;
  /** The repository's remote belongs to a registered forge. */
  forgeProvider: boolean;
  /** That forge has a git credential which can be sealed to this runtime. */
  forgeCredential: boolean;
}

/**
 * The mode a runtime takes a workstream in, or the mode that keeps it from
 * taking it.
 *
 * The first claim fixes the mode: `forge` for a runtime with its own checkout
 * that can reach the repository's forge with a credential, `mirror` for every
 * other. Afterwards a `forge` workstream goes only to runtimes that push to
 * the forge, and a `mirror` one never to a runtime that would: its commits are
 * not on the forge, so that run would start from the base and lose them.
 */
export function decideWorkspaceClaim(input: WorkspaceClaimInput): { mode: WorkspaceMode } | { skip: WorkspaceMode } {
  const pushesToForge = input.transport === "git" && input.forgeWorkspace;
  const eligible = pushesToForge && input.forgeProvider && input.forgeCredential;
  if (input.fixed === null) return { mode: eligible ? "forge" : "mirror" };
  if (input.fixed === "forge") return pushesToForge ? { mode: "forge" } : { skip: "forge" };
  return eligible ? { skip: "mirror" } : { mode: "mirror" };
}

/** Where a worker asks, with its lease's run token, for its repository's forge credential as it is now. */
export const FORGE_ACCESS_PATH = "/api/agent/tools/forge-access";

/** Commits of a workstream that did not reach the remote: they exist only in one runtime's checkout. */
export interface UnpushedWork {
  runtimeId: string;
  sha: string;
}

/**
 * Whether a runtime may take a run of a workstream. While one runtime holds
 * the workstream's unpushed commits, only that runtime may: any other would
 * start from what the remote has and work without them.
 */
export function decideUnpushedClaim(holder: string | null, runtimeId: string): "take" | "wait" {
  return holder === null || holder === runtimeId ? "take" : "wait";
}

/** Why a queued run waits for the one computer that holds its workstream's unpushed commits. */
export function unpushedWaitReason(computer: string, online: boolean): string {
  return online
    ? `Waiting for ${computer}: it holds this workstream's unpushed commits`
    : `Waiting for ${computer}, which is offline: it holds this workstream's unpushed commits. Bring it back online, or discard those commits to continue on another computer from what the forge has.`;
}

/**
 * Who holds unpushed commits after a run ended. A run that reports a local
 * head it could not push holds them. They are let go only by the runtime that
 * held them, once it reports a pushed head or completes with nothing left over.
 */
export function unpushedAfterRun(
  current: UnpushedWork | null,
  run: { runtimeId: string | null; status: "completed" | "failed" | "cancelled"; headSha: string | null; unpushedHead: string | null },
): UnpushedWork | null {
  if (run.unpushedHead && run.runtimeId) return { runtimeId: run.runtimeId, sha: run.unpushedHead };
  if (!current || run.runtimeId !== current.runtimeId) return current;
  return run.headSha || run.status === "completed" ? null : current;
}

/** What the user is told about commits one computer holds unpushed, with the way out when it will not come back. */
export function unpushedAttentionDetail(computer: string, sha: string): string {
  return `${computer} holds commits of this workstream that never reached the forge (${sha.slice(0, 7)}). The next run waits for that computer and pushes them. If it will not come back, discard them: the next run then starts on another computer from what the forge has, without that work.`;
}

/** What discarding did, said back to whoever asked for it. */
export function unpushedDiscardedMessage(computer: string, sha: string): string {
  return `Autopilot no longer waits for ${computer}. Its unpushed commits (${sha.slice(0, 7)}) will not be pushed; the next run starts from what the forge has, on any computer. They are not deleted from ${computer}'s checkout.`;
}

/** Why a change request cannot be opened for a forge workspace whose branch the forge does not have. */
export function branchNotOnForgeMessage(forgeLabel: string, holder: string | null): string {
  const where = holder ? ` (its commits are on ${holder})` : "";
  return `This workstream's branch is not on ${forgeLabel} yet: its last run did not push${where}. Send a message or retry to push it.`;
}

/** Why a queued run stays queued when no connected runtime can take its workstream's mode. */
export function workspaceWaitReason(mode: WorkspaceMode): string {
  return mode === "mirror"
    ? "This workstream's branch exists only on the control plane, from before work was pushed straight to the forge. The connected computers work from the forge and cannot continue it. Start the ticket again as a new workstream."
    : "This workstream's branch lives on the forge. It is waiting for a computer that keeps its own checkout; the connected ones share the control plane's disk.";
}

/** Why a terminal cannot open on the control plane for a `forge` workstream. */
export function forgeTerminalMessage(runtimeName: string | null): string {
  const where = runtimeName ? `on ${runtimeName}, the computer that last ran it` : "on the computer that runs it";
  return `This workstream's checkout lives ${where}, not on the control plane, so a terminal cannot open here.`;
}

/** A forge comparison in the shape the diff routes answer with. */
export function comparisonDiff(forgeLabel: string, comparison: BranchComparison, base: string, head: string) {
  const sum = (pick: (file: BranchComparison["files"][number]) => number) =>
    comparison.files.reduce((total, file) => total + pick(file), 0);
  return {
    patch: comparison.patch,
    files: comparison.files.length,
    additions: sum((file) => file.additions),
    deletions: sum((file) => file.deletions),
    numstat: comparison.files.map(({ path, additions, deletions }) => ({ path, additions, deletions })),
    commits: comparison.commits,
    base,
    head,
    compareUrl: comparison.url,
    ...(comparison.truncated
      ? {
          truncated: true,
          note: `${forgeLabel} returned only part of this change (${comparison.files.length} files). See all of it at ${comparison.url}`,
        }
      : {}),
  };
}

/** What a worker says about the branch it pushed, as its `complete` message carries it. */
export interface WorkspaceReport {
  headSha?: string;
  diffStat?: WorkspaceDiffStat;
  changedPaths?: string[];
  mergesCleanly?: boolean | null;
  /** The worker's local head when it holds commits that did not reach the remote. */
  unpushedHead?: string;
}

/** A forge workspace's report, with nothing about its shape taken on trust. */
export function forgeReport(reported: WorkspaceReport | undefined) {
  const count = (value: unknown) => (Number.isFinite(Number(value)) && Number(value) > 0 ? Math.floor(Number(value)) : 0);
  const stat = reported?.diffStat;
  return {
    headSha: reported?.headSha?.trim() || null,
    diffStat: stat ? { files: count(stat.files), additions: count(stat.additions), deletions: count(stat.deletions) } : undefined,
    changedPaths: Array.isArray(reported?.changedPaths)
      ? reported.changedPaths.filter((path): path is string => typeof path === "string").slice(0, MAX_REPORTED_CHANGED_PATHS)
      : null,
    mergesCleanly: typeof reported?.mergesCleanly === "boolean" ? reported.mergesCleanly : null,
  };
}
