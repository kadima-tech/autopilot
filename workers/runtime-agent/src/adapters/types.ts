import type {
  AgentToolAccess,
  AttachmentData,
  DesignHandoffReference,
  RepositoryModelReference,
} from "@autopilot/contracts";

/** An attachment as the worker sees it: bytes plus the path it was written to. */
export interface TaskAttachment extends AttachmentData {
  path?: string;
}

export interface AdapterContext {
  runId: string;
  purpose?: "planning" | "design";
  /** Workstream this run belongs to; harness state is scoped to it. */
  workstreamId?: string;
  worktree: string;
  /**
   * Run-scoped tool access. `openChangeUrl` is null when the repository has no
   * review remote, but the image tool is always present.
   */
  tools?: AgentToolAccess | null;
  /** Harness conversation to continue, when the workstream has one. */
  resumeSessionId?: string | null;
  /** Imported harness configuration to apply, if the task selected one. */
  profile: {
    configDirEnv: string | null;
    subdir: string | null;
    files: Record<string, string>;
    settings: Record<string, unknown>;
    /** Live config directory this profile was imported from, when known. */
    sourcePath: string | null;
  } | null;
  branch: string;
  /** Branch the workstream will merge into (main, master, …). */
  baseBranch?: string;
  /** Workstream branch this run branch was forked from. */
  workstreamBranch?: string;
  /** This run exists to merge the latest base and resolve conflicts. */
  conflictFix?: boolean;
  model: string;
  task: {
    title: string;
    objective: string;
    risk: string;
    attachments?: TaskAttachment[];
    /** Approved, pinned design reference materialised into the worktree. */
    design?: DesignHandoffReference;
    /** Maintained repository map materialised read-only into the worktree. */
    repository?: RepositoryModelReference;
  };
  emit: (type: string, payload: Record<string, unknown>) => void;
  signal: AbortSignal;
  log: (msg: string) => void;
}

export interface AdapterResult {
  summary: string;
}

export type Adapter = (ctx: AdapterContext) => Promise<AdapterResult>;
