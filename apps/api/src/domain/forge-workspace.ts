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
