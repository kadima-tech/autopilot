import type {
  AgentToolAccess,
  AttachmentData,
  ComposedPrompt,
  DesignHandoffReference,
  LeaseBilling,
  LeaseBrokerCapability,
  LeaseChat,
  ReportedRunUsage,
} from "@autopilot/contracts";
import type { RunCredential } from "../run-credential";

/** An attachment as the worker sees it: bytes plus the path it was written to. */
export interface TaskAttachment extends AttachmentData {
  path?: string;
}

export interface AdapterContext {
  runId: string;
  /** A scratch directory has no repository: harness state lives in it and nothing is committed. */
  workspaceKind: LeaseChat["workspace"];
  /** The run's prompt, composed from the lease's prompt parts. */
  prompt: ComposedPrompt;
  /** Workstream this run belongs to; harness state is scoped to it. */
  workstreamId?: string;
  worktree: string;
  /**
   * Run-scoped tool access. `openChangeUrl` is null when the repository has no
   * review remote, but the image tool is always present.
   */
  tools?: AgentToolAccess | null;
  /** Tool verbs the shim accepts; anything else is refused. */
  toolGrants?: LeaseChat["toolGrants"];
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
  /**
   * The profile's vault credential, decrypted for this run only.
   *
   * Adapters put `envVar=value` in the harness child's environment and must
   * not link an ambient login when it is present: the profile wins over the
   * machine. The value must never be logged, emitted or written to disk.
   */
  credential?: RunCredential | null;
  /**
   * How this run pays, stated by the control plane before the harness starts.
   * Absent on an older control plane; the adapter then keeps the historical
   * API-key behaviour and never guesses subscription usage.
   */
  billing?: LeaseBilling | null;
  /**
   * A lease-bound capability to mint a short-lived subscription access token.
   * Set only for a subscription run. The refresh token is never here.
   */
  broker?: LeaseBrokerCapability | null;
  /** HTTP base of the control plane, for the mint endpoint and tool URLs. */
  controlBase?: string | null;
  branch: string;
  /** Branch the workstream will merge into (main, master, …). */
  baseBranch?: string;
  /** Workstream branch this run branch was forked from. */
  workstreamBranch?: string;
  model: string;
  task: {
    title: string;
    objective: string;
    risk: string;
    attachments?: TaskAttachment[];
    /** Approved, pinned design reference materialised into the worktree. */
    design?: DesignHandoffReference;
  };
  emit: (type: string, payload: Record<string, unknown>) => void;
  /**
   * Report a partial consumption reading as the harness emits it. The runner
   * merges these and adds the measured duration; an adapter that cannot report
   * usage simply never calls it.
   */
  reportUsage?: (usage: ReportedRunUsage) => void;
  signal: AbortSignal;
  log: (msg: string) => void;
}

export interface AdapterResult {
  summary: string;
  /** The harness's own final message, unabridged and without a fallback. */
  reply?: string;
}

export type Adapter = (ctx: AdapterContext) => Promise<AdapterResult>;
