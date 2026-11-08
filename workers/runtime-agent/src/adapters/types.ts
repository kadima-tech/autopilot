import type { AttachmentData } from "@autopilot/contracts";

/** An attachment as the worker sees it: bytes plus the path it was written to. */
export interface TaskAttachment extends AttachmentData {
  path?: string;
}

export interface AdapterContext {
  runId: string;
  worktree: string;
  /** Run-scoped tool access, or null when the repo has no review remote. */
  tools?: { openChangeUrl: string; token: string } | null;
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
  model: string;
  task: { title: string; objective: string; risk: string; attachments?: TaskAttachment[] };
  emit: (type: string, payload: Record<string, unknown>) => void;
  signal: AbortSignal;
  log: (msg: string) => void;
}

export interface AdapterResult {
  summary: string;
}

export type Adapter = (ctx: AdapterContext) => Promise<AdapterResult>;
