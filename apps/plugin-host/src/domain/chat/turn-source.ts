import type {
  ChatRef,
  ChatSurface,
  ControlToWorker,
  PushRefusalKind,
  ReportedRunUsage,
  WorkspaceDiffStat,
  WorkspaceTransport,
} from "@autopilot/contracts";

export type LeaseGrant = Extract<ControlToWorker, { type: "lease" }>;

/** The lease fields every worker write carries. */
export interface LeaseFence {
  runId: string;
  leaseId: string;
  epoch: number;
}

export interface LeaseEventMessage extends LeaseFence {
  event: { type: string; payload: unknown };
}

export interface LeaseCompleteMessage extends LeaseFence {
  status: "completed" | "failed" | "cancelled";
  summary?: string;
  error?: string;
  /** v2 `chat.output` contents, or the v1 design `artifact`. */
  output?: unknown;
  /** Git transport: the commit the worker pushed. */
  headSha?: string;
  /** Forge workspace: what the worker measured on the branch it pushed. */
  diffStat?: WorkspaceDiffStat;
  changedPaths?: string[];
  mergesCleanly?: boolean | null;
  /** The worker's local head when it holds commits that did not reach the remote. */
  unpushedHead?: string;
  /** Why the forge refused the push, and whether pushing again unchanged can succeed. */
  pushRefused?: { kind: PushRefusalKind; retryable: boolean };
  /** What the harness reported it consumed. */
  usage?: ReportedRunUsage;
}

/** How the claiming runtime reaches the workspace; the hub decides it per runtime. */
export interface ClaimOptions {
  transport: WorkspaceTransport;
  /** The connecting worker process; a recovered lease records it as its owner. */
  incarnation?: string;
  /** The runtime advertised `capabilities.forgeWorkspace`. */
  forgeWorkspace?: boolean;
  /** The workspace modes some connected runtime takes; a run skipped for its mode says why it waits only when none does. */
  fleet?: { forge: boolean; mirror: boolean };
}

export interface EndedTurn {
  runtimeId: string;
  /** Null for a node turn, which has no chat screen of its own. */
  ref: ChatRef | null;
}

/**
 * One kind of leased turn, as the worker hub sees it.
 *
 * The hub owns sockets, capacity and fairness; a source owns its turn store,
 * the fence and what a turn means for its feature. Every fenced-out write
 * throws `StaleLeaseError`, whichever store backs the source.
 */
export interface TurnSource {
  /** The source's name, also its fairness slot. */
  readonly surface: "workstream" | "planning" | "design" | "supervisor" | "node";
  /** Surfaces whose lease messages this source handles. */
  readonly handles: readonly ChatSurface[];
  /** Plugin node container ids this source also handles. */
  readonly agents?: readonly string[];
  /** Lease the oldest queued turn this runtime can run, or null. */
  claimNext(runtimeId: string, adapters: string[], options?: ClaimOptions): Promise<LeaseGrant | null>;
  onHeartbeat(runtimeId: string, msg: LeaseFence): Promise<void>;
  onEvent(runtimeId: string, msg: LeaseEventMessage): Promise<void>;
  /** Returns the chat the turn belonged to. */
  onComplete(runtimeId: string, msg: LeaseCompleteMessage): Promise<ChatRef | null>;
  /** End turns whose lease ran out; returns the runtimes that freed a slot. */
  expire(): Promise<EndedTurn[]>;
  /** At boot: end turns no worker can still be running. Returns how many. */
  recover(): Promise<number>;
  /**
   * Stop a turn on the control plane. `released` says whether its slot is free
   * now; otherwise it frees when the worker reports completion.
   */
  cancel(turnId: string): Promise<{ runtimeId: string | null; released: boolean } | null>;
  /** Turns leased now, on every runtime; a workstream source reads the lease table. */
  activeTotal(): number | Promise<number>;
  activeForRuntime(runtimeId: string): number | Promise<number>;
  /** Take back turns a reconnecting worker process is still running. */
  adopt?(runtimeId: string, incarnation?: string | null, activeRuns?: string[] | null): Promise<number>;
}

/**
 * Round-robin across sources from `cursor`: the first source that grants wins
 * and the next pass starts after it. A source with a claimable turn is
 * therefore granted within `sources.length` grants, however busy the others
 * are. A source that throws is skipped for this pass.
 */
export async function claimFairly(
  sources: readonly TurnSource[],
  cursor: number,
  runtimeId: string,
  adapters: string[],
  onError: (source: TurnSource, err: unknown) => void = () => {},
  options: ClaimOptions = { transport: "shared" },
): Promise<{ lease: LeaseGrant; source: TurnSource; cursor: number } | null> {
  for (let offset = 0; offset < sources.length; offset += 1) {
    const index = (cursor + offset) % sources.length;
    const source = sources[index]!;
    let lease: LeaseGrant | null = null;
    try {
      lease = await source.claimNext(runtimeId, adapters, options);
    } catch (err) {
      onError(source, err);
    }
    if (lease) return { lease, source, cursor: (index + 1) % sources.length };
  }
  return null;
}
