import { offeredCapabilities } from "./runtime-capabilities";
import type { SupervisorAgent } from "./supervisor-agent";
import type { DesignAgentService } from "./design-agent";
import type { Server } from "node:http";
import { randomUUID } from "node:crypto";
import type { PlanningService } from "./planning";
import { WebSocket, WebSocketServer } from "ws";
import {
  ChatSurface,
  type CredentialCiphertext,
  type BrokerUsageProfile,
  type ChatRef,
  type ControlToWorker,
  type DetectedSandbox,
  type HarnessCredentialProbe as ControlToWorkerProbe,
  type HarnessModelCatalog,
  type ReportedRunUsage,
  type SealedBoxEnvelope as ControlToWorkerVaultKey,
  type ExecCheckout,
  type WorkerToControl,
  type WorkspaceCheckout,
  type WorkspaceTransport,
} from "@autopilot/contracts";
import { WORKER_PROTOCOL_VERSION, agentsPerComputer, type RuntimeControlMessage, isVirtualDesktopKind, isViewerOp, readLeaseMessage, type VirtualDesktopKind, type VirtualDesktopOp, type VirtualDesktopViewerOp, type WorkerPluginPackage } from "@autopilot/contracts";
import type { Db } from "../db";
import { type AuthConfig, workerAuthorized } from "./auth";
import { claimRuntimeIdentity } from "./runtime-identity";
import { credentialProbesForRuntime, vaultEnvelopeForRuntime } from "./harness-credentials";
import { brokerUsageProfiles, mintUsageToken } from "./credential-broker";
import { safeUsage } from "./harness-instances";
import { NodeTurnSource } from "./chat/node-turns";
import { DesignTurnSource } from "./chat/sources/design";
import { PlanningTurnSource } from "./chat/sources/planning";
import { WORKSTREAM_LEASE_TTL_MS, WorkstreamTurnSource } from "./chat/sources/workstream";
import { claimFairly, type ClaimOptions, type EndedTurn, type LeaseCompleteMessage, type LeaseGrant, type TurnSource } from "./chat/turn-source";
import type { CommandService } from "./commands";
import { StaleLeaseError } from "./lease-fence";
import { mergeModelCatalogWithLastKnown } from "./model-selection";
import type { MemoryService } from "./memory";
import type { GitGrant } from "./git-http";
import { CheckoutLeases, WORKSPACE_EXEC_TIMEOUT_MS, type VerifyRuntime } from "./checkout-provisioning";
import type { RepoManager } from "./repo-manager";
import type { AgentSlots } from "./project-task-start";
import type { EventStore, StreamMessage } from "./store";
import { HubLink, LinkSocket, type DispatchState, type GrantRequest, type WorkerSocket } from "./worker-hub-link";
import type { WorkspaceReport } from "./forge-workspace";

type Row = Record<string, any>;

/** A lease message as either protocol version puts it on the wire. */
interface LeaseWireMessage {
  type: string;
  surface?: string;
  runId: string;
  leaseId: string;
  epoch: number;
  event?: { type: string; payload: unknown };
  status?: "completed" | "failed" | "cancelled";
  summary?: string;
  error?: string;
  /** v2 `chat.output` contents. */
  output?: unknown;
  /** v1 `design.complete` artifact. */
  artifact?: unknown;
  headSha?: string;
  /** What the harness reported it consumed. */
  usage?: ReportedRunUsage;
}

/**
 * Carry the last known model list across a runtime re-registration.
 *
 * The incoming capabilities are authoritative for readiness and versions, but
 * an empty failed catalog is not an improvement over the previous usable list.
 */
function preserveLastKnownCatalogs(previous: unknown, next: unknown): Record<string, any> {
  const objectOf = (value: unknown): Record<string, any> => {
    if (typeof value === "string") {
      try {
        const parsed = JSON.parse(value) as unknown;
        return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as Record<string, any>) : {};
      } catch {
        return {};
      }
    }
    return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, any>) : {};
  };
  const incoming = objectOf(next);
  const before = objectOf(previous);
  const previousHarnesses = new Map<string, Record<string, any>>();
  for (const raw of Array.isArray(before.harnesses) ? before.harnesses : []) {
    if (!raw || typeof raw !== "object") continue;
    if (raw.id !== undefined) previousHarnesses.set(String(raw.id), raw as Record<string, any>);
  }
  const harnesses = (Array.isArray(incoming.harnesses) ? incoming.harnesses : []).map((raw: unknown) => {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return raw;
    const harness = raw as Record<string, any>;
    const prior = previousHarnesses.get(String(harness.id ?? ""));
    if (!prior?.models) return harness;
    if (!harness.models) {
      return {
        ...harness,
        models: { ...(prior.models as HarnessModelCatalog), stale: true },
      };
    }
    return {
      ...harness,
      models: mergeModelCatalogWithLastKnown(prior.models as HarnessModelCatalog, harness.models as HarnessModelCatalog),
    };
  });
  // Account usage arrives on its own message, never in a hello, and the
  // worker sends it only when it changes: a re-register keeps it.
  const profileUsage = incoming.profileUsage ?? before.profileUsage;
  return { ...incoming, ...(profileUsage !== undefined ? { profileUsage } : {}), harnesses };
}

type RuntimeRequestResult = {
  ok: boolean;
  detail: string;
  /** What a `workspace.exec` printed, and the PNG a capture wrote. */
  output?: string;
  screenshot?: { name: string; mimeType: string; data: string };
  /** Where a `workspace.exec` ran, or why not; absent from an older worker. */
  checkout?: ExecCheckout;
  /** The command's exit status, when it exited (`investigate.exec`). */
  exitCode?: number;
};


/** A request sent to one runtime, waiting for its `*.result` message. */
interface RuntimeRequestWaiter {
  runtimeId: string;
  /** What the request was doing, for the shutdown message. */
  doing: string;
  resolve: (result: RuntimeRequestResult) => void;
  timer: NodeJS.Timeout;
  /** Told each progress line the runtime sends before its result. */
  onProgress?: (detail: string) => void;
}

/** null until the runtime answers the workspace probe. */
type WorkspaceMode = WorkspaceTransport | "none" | null;

interface SocketEntry {
  runtimeId: string;
  ws: WorkerSocket;
  active: number;
  max: number;
  mode: WorkspaceMode;
  /** What the runtime advertised in `capabilities.workspaces`. */
  transports: WorkspaceTransport[];
  /** It advertised `capabilities.forgeWorkspace`: it can be leased a branch that lives on the forge. */
  forgeWorkspace: boolean;
  /** It advertised `capabilities.checkoutOnDemand`: it can prepare a checkout for `workspace.exec`. */
  checkoutOnDemand: boolean;
  /** It advertised `capabilities.investigate`: it runs `investigate.exec`. */
  investigate: boolean;
  /** Opens grant credentials for live-system investigation commands. */
  investigateLive: boolean;
  /** The kinds of virtual desktop it runs `desktop.exec` for; empty when it runs none. */
  desktopKinds: string[];
  protocol: number;
  /** The worker process behind this socket; a restart gets a new id. */
  incarnation: string | null;
  /** Only an approved device key is admitted to lease dispatch. */
  approved: boolean;
}

/** An approved, connected worker in a mode that takes leases. */
function leasable(entry: SocketEntry): boolean {
  return entry.approved && entry.ws.readyState === WebSocket.OPEN && (entry.mode === "shared" || entry.mode === "git");
}

function advertisedTransports(capabilities: Record<string, unknown> | null | undefined): WorkspaceTransport[] {
  const listed = Array.isArray(capabilities?.workspaces) ? capabilities.workspaces : ["shared"];
  return listed.filter((value): value is WorkspaceTransport => value === "shared" || value === "git");
}

/** The virtual desktop kinds a worker runs: a worker from before kinds advertised only `desktop` and runs macOS ones. */
export function advertisedDesktopKinds(capabilities: { desktop?: boolean; desktopKinds?: unknown } | null | undefined): string[] {
  if (capabilities?.desktop !== true) return [];
  if (!Array.isArray(capabilities.desktopKinds)) return ["macos"];
  return capabilities.desktopKinds.filter((kind): kind is string => isVirtualDesktopKind(kind));
}

const HEARTBEAT_MS = 5000;
/** How long a connected worker has to answer a ping before a newcomer under its runtime id may replace it. */
const DUPLICATE_PING_MS = 3000;
/** Close code for a second worker process under a runtime id that is connected; the worker backs off on it. */
export const DUPLICATE_RUNTIME_CLOSE = 4009;

/** Whether the socket is open and answers a ping within `ms`. */
function socketAnswers(ws: WebSocket, ms: number): Promise<boolean> {
  if (ws.readyState !== WebSocket.OPEN) return Promise.resolve(false);
  return new Promise((resolve) => {
    const done = (answered: boolean) => {
      clearTimeout(timer);
      ws.off("pong", onPong);
      resolve(answered);
    };
    const onPong = () => done(true);
    const timer = setTimeout(() => done(false), ms);
    ws.on("pong", onPong);
    try {
      ws.ping();
    } catch {
      done(false);
    }
  });
}
/** How many finished workstreams a connecting `git` runtime is told to release. */
const FINISHED_RELEASE_LIMIT = 2000;
/** The installer itself is capped at 15 minutes; leave room for transfer + cleanup. */
const SANDBOX_INSTALL_TIMEOUT_MS = 20 * 60_000;
const MODEL_REFRESH_TIMEOUT_MS = 30_000;
const HARNESS_INSTALL_TIMEOUT_MS = 10 * 60_000;

/** How often the hub looks for grantable work even if no event announced it. */
const DISPATCH_SWEEP_MS = 5000;

/**
 * C3 — the worker protocol.
 *
 * Lease + fencing token is the core of it: heartbeats alone cannot stop a
 * resurrected worker from writing, so every write carries the lease epoch and
 * the control plane rejects anything from a stale one.
 */
export class WorkerHub {
  private wss: WebSocketServer | null = null;
  /** Set when the Rust server holds the workers' sockets (`AUTOPILOT_WORKER_HUB=rust`). */
  private link: HubLink | null = null;
  private sockets = new Map<string, SocketEntry>();
  private auth: AuthConfig = { apiToken: null, workerToken: null };
  private workspaceProbe: { path: string; id: string } | null = null;
  private gitTransport = false;
  private readonly workstream: WorkstreamTurnSource;
  private readonly nodes: NodeTurnSource;
  private readonly design: DesignTurnSource | null;
  private readonly sources: TurnSource[];
  /** Where the next fair claim starts; see claimFairly. */
  private cursor = 0;
  /** Requests to one runtime (installs, model refreshes) by request id. */
  private runtimeRequests = new Map<string, RuntimeRequestWaiter>();
  /** Checkout leases for Verify steps prepared on a runtime that never ran the work. */
  readonly checkoutLeases: CheckoutLeases;
  private timer: NodeJS.Timeout | null = null;
  private sweepTimer: NodeJS.Timeout | null = null;
  private ticking = false;
  private dispatchPending = false;
  private stopped = false;

  /**
   * The hub used to poll the database every 400ms, even with nothing queued.
   * Dispatch is now event-driven: a queued run, a worker connecting, or a
   * lease finishing wakes it. The only recurring timer is a once-a-second
   * lease-expiry check while a lease is actually held.
   */
  private readonly onStoreMessage = (msg: StreamMessage) => {
    if ((msg.kind === "event" && msg.event.type === "run.queued") || msg.kind === "planning" || msg.kind === "design" || msg.kind === "board") this.wake();
  };

  constructor(
    private db: Db,
    private store: EventStore,
    private commands: CommandService,
    private repos: RepoManager,
    /** Base URL a worker on this machine can reach the control plane on. */
    private apiBaseUrl = process.env.AUTOPILOT_API_URL ?? "http://127.0.0.1:3001",
    planning?: PlanningService,
    design?: DesignAgentService,
    memory?: MemoryService,
    private supervisor?: SupervisorAgent,
  ) {
    this.checkoutLeases = new CheckoutLeases(db);
    this.workstream = new WorkstreamTurnSource(db, store, commands, repos, apiBaseUrl, memory);
    this.nodes = new NodeTurnSource(db);
    this.design = design ? new DesignTurnSource(db, design) : null;
    this.sources = [
      this.workstream,
      this.nodes,
      ...(planning ? [new PlanningTurnSource(db, planning)] : []),
      ...(this.design ? [this.design] : []),
      ...(supervisor ? [supervisor] : []),
    ];
  }

  private sourceFor(agent: string): TurnSource | undefined {
    return this.sources.find((source) => source.handles.includes(agent as ChatSurface) || source.agents?.includes(agent));
  }

  /** End every turn the previous process left running, on every surface. */
  async recover(reason = "the platform restarted while this run was in flight"): Promise<Record<string, number>> {
    const recovered: Record<string, number> = {};
    for (const source of this.sources) {
      recovered[source.surface] = source === this.workstream ? await this.workstream.recover(reason) : await source.recover();
    }
    return recovered;
  }

  /** Let a workstream run's lease lapse on the next pass (tests). */
  expireLeaseNow(runId: string): Promise<void> {
    return this.workstream.expireNow(runId);
  }

  /** Forget what this process rebuilt at boot, as a fresh API process starts (tests). */
  forgetLeases() {
    this.workstream.forgetLeases();
  }

  /**
   * The Rust server holds the sockets and owns the workstream leases' renewal,
   * expiry, adoption and rebuild at boot; this hub still grants and ends them.
   * Set before `recover`.
   */
  useServerLeases() {
    this.workstream.serverOwnsLeases = true;
  }

  /**
   * With the plugin host there too, the Rust server leases, expires and
   * recovers PM, breakout and canvas turns (`planning_turns.rs`); this hub
   * keeps the source only for its name in the dispatch order. Set before `recover`.
   */
  useServerChatTurns() {
    for (const source of this.sources) if (source instanceof PlanningTurnSource) source.serverOwned = true;
    this.serverChatTurns = true;
  }

  /** The Rust server runs the workstream lifecycle and releases a finished workstream's desktops itself. */
  private serverChatTurns = false;

  /**
   * The Rust server also grants design turns, takes their events and
   * completions, counts their slots and expires them
   * (`AUTOPILOT_PLUGIN_HOST=rust`). Set before `recover`.
   */
  useServerDesignTurns() {
    if (this.design) this.design.serverOwnsTurns = true;
  }

  /**
   * The Rust server also selects, counts, fences and finishes node turns
   * (`AUTOPILOT_PLUGIN_HOST=rust` with the Rust hub); this hub only builds
   * the grant for the turn it chose. Set before `recover`.
   */
  useServerNodeTurns() {
    this.nodes.serverOwnsTurns = true;
  }

  /**
   * The Rust server also queues, grants, fences, counts, expires and recovers
   * the Head of Product's and the voice agent's turns (`supervisor_turns.rs`),
   * so `dispatch-state` leaves them out. Set before `recover`.
   */
  useServerSupervisorTurns() {
    if (this.supervisor) this.supervisor.serverOwned = true;
  }

  /** Every turn one runtime holds, on every source. */
  private async activeOn(runtimeId: string): Promise<number> {
    let total = 0;
    for (const source of this.sources) total += await source.activeForRuntime(runtimeId);
    return total;
  }

  /**
   * Without a probe every runtime is assumed to share this filesystem, which is
   * how tests and older embeddings construct the hub. `gitTransport` says the
   * git endpoint is served, so a runtime that cannot see the data directory
   * may still take leases over git.
   */
  /** Where a node turn's scratch workspace is created. */
  configureNodeWorkspace(dataDir: string) {
    this.nodes.setDataDir(dataDir);
  }

  configureAccess(auth: AuthConfig, workspaceProbe: { path: string; id: string } | null, options: { gitTransport?: boolean } = {}) {
    this.auth = auth;
    this.workspaceProbe = workspaceProbe;
    this.gitTransport = options.gitTransport ?? false;
  }

  /** Authorise a request to the git endpoint by its lease token. */
  async authorizeGit(token: string, repoId: string): Promise<GitGrant | null> {
    return (await this.workstream.authorizeGit(token, repoId)) ?? this.checkoutLeases.authorizeGit(token, repoId);
  }

  /** The approved, connected runtimes a Verify step can run on. */
  async verifyRuntimes(): Promise<VerifyRuntime[]> {
    const open = [...this.sockets.values()].filter(
      (entry) => entry.approved && entry.ws.readyState === WebSocket.OPEN && (entry.mode === "shared" || entry.mode === "git"),
    );
    if (!open.length) return [];
    const rows = await this.db.rows<Row>(`select id, name, public_key from runtimes where id = any($1)`, [open.map((entry) => entry.runtimeId)]);
    const byId = new Map(rows.map((row) => [String(row.id), row]));
    // The local runtime first: it is the computer the app and `pnpm dev` start.
    const ordered = [...open].sort((a, b) => Number(b.runtimeId === "rt_local") - Number(a.runtimeId === "rt_local"));
    return ordered.map((entry) => {
      const row = byId.get(entry.runtimeId);
      return {
        runtimeId: entry.runtimeId,
        name: String(row?.name ?? entry.runtimeId),
        transport: entry.mode === "git" ? "git" : "shared",
        forgeWorkspace: entry.forgeWorkspace,
        checkoutOnDemand: entry.checkoutOnDemand,
        publicKey: row?.public_key ? String(row.public_key) : null,
      };
    });
  }

  /**
   * How a runtime that answered the probe takes leases: the shared data
   * directory when it can see it, otherwise git when both sides support it,
   * otherwise not at all (a runtime that predates the git transport).
   */
  private modeFor(entry: SocketEntry, installId: string | null): WorkspaceMode {
    if (this.workspaceProbe === null || installId === this.workspaceProbe.id) return "shared";
    return this.gitTransport && entry.transports.includes("git") ? "git" : "none";
  }

  /**
   * Serve `/api/worker`, or with `linkToken` accept the Rust server's link
   * instead: it then holds the sockets and this hub keeps the runs.
   */
  attach(server: Server, linkToken?: string) {
    this.stopped = false;
    if (linkToken) {
      this.link = new HubLink(server, linkToken, {
        opened: () => {
          this.link?.config({
            heartbeatMs: HEARTBEAT_MS,
            sources: this.sources.map((source) => source.surface),
          });
          this.link?.plugins(this.workerPlugins());
        },
        connected: (socket, approved, hello) => {
          socket.registered = this.onLinkedHello(socket, approved, hello);
        },
        message: (socket, text) => {
          if (socket.runtimeId) void this.onWorkerFrame(socket, socket.runtimeId, text);
        },
        approval: (socket, approved) => {
          const entry = socket.runtimeId ? this.sockets.get(socket.runtimeId) : undefined;
          if (entry?.ws !== socket) return;
          entry.approved = approved;
          this.wake();
        },
        mode: (socket, mode) => {
          void socket.registered.then(() => {
            const entry = socket.runtimeId ? this.sockets.get(socket.runtimeId) : undefined;
            if (entry?.ws === socket) entry.mode = mode;
          });
        },
        closed: (socket) => {
          if (socket.runtimeId) void this.onSocketClosed(socket, socket.runtimeId, false);
        },
        released: (runtimeId, workstreamId, surface) =>
          this.turnEnded({ runtimeId, ref: workstreamId ? { surface, id: workstreamId } : null }),
        dispatchState: () => this.linkedDispatchState(),
        grant: (request) => this.grantLinked(request),
        leased: (runtimeId) => {
          const entry = this.sockets.get(runtimeId);
          if (entry) entry.active += 1;
        },
        freed: (runtimeId) => {
          const entry = this.sockets.get(runtimeId);
          if (entry) entry.active = Math.max(0, entry.active - 1);
        },
        prepareWorkstream: (workstreamId) => void this.commands.prepareWorkstream?.(workstreamId),
        call: (method, params) => this.commands.serverCall(method, params),
      });
    } else {
      this.wss = new WebSocketServer({ server, path: "/api/worker" });
      this.wss.on("connection", (ws) => this.onConnection(ws));
    }
    this.store.bus.on("message", this.onStoreMessage);
    // Self-heal: a missed event must not strand queued work, so sweep for
    // grantable work on a slow timer as well.
    this.sweepTimer = setInterval(() => this.wake(), DISPATCH_SWEEP_MS);
    this.sweepTimer.unref?.();
    this.wake();
  }

  stop() {
    this.stopped = true;
    this.store.bus.off("message", this.onStoreMessage);
    if (this.sweepTimer) clearInterval(this.sweepTimer);
    this.sweepTimer = null;
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    for (const pending of this.runtimeRequests.values()) {
      clearTimeout(pending.timer);
      pending.resolve({ ok: false, detail: `The control plane stopped while ${pending.doing}.` });
    }
    this.runtimeRequests.clear();
    this.wss?.close();
    this.link?.close();
  }

  /** Ask for a dispatch pass on the next turn (cheap and idempotent). */
  wake() {
    this.dispatchPending = true;
    this.schedule(0);
  }

  private schedule(delayMs: number) {
    if (this.stopped) return;
    if (this.timer) {
      // A pending immediate pass already covers a longer delay.
      if (delayMs > 0) return;
      clearTimeout(this.timer);
    }
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.tick();
    }, delayMs);
    this.timer.unref?.();
  }

  /** Every computer that can be leased work now, with its slots: the fleet's real capacity. */
  agentSlots(): AgentSlots[] {
    return [...this.sockets.values()]
      .filter(leasable)
      .map((entry) => ({ runtimeId: entry.runtimeId, max: entry.max, active: entry.active }));
  }

  cancelPlanningRun(runId: string, runtimeId: string | null) {
    this.releaseCancelled(runId, runtimeId);
  }

  private releaseCancelled(runId: string, runtimeId: string | null) {
    if (runtimeId) {
      const entry = this.sockets.get(runtimeId);
      if (entry) { this.send(entry.ws, { type: "cancel", runId }); entry.active = Math.max(0, entry.active - 1); }
    }
    this.wake();
  }

  async cancelRun(runId: string): Promise<void> {
    const runtimeId = await this.workstream.holder(runId);
    if (!runtimeId) return;
    const entry = this.sockets.get(runtimeId);
    if (entry && entry.ws.readyState === WebSocket.OPEN) {
      this.send(entry.ws, { type: "cancel", runId, ...((await this.commands.isInterrupted?.(runId)) ? { keepWork: true } : {}) });
    }
  }

  /**
   * Stop one turn through its source and tell the worker holding it. Planning
   * and design free the slot now; a workstream run frees it when the worker
   * reports the cancellation.
   */
  async cancelTurn(surface: ChatSurface, turnId: string) {
    const source = this.sourceFor(surface);
    if (!source) return null;
    const ended = await source.cancel(turnId);
    if (!ended) return null;
    if (ended.released) this.releaseCancelled(turnId, ended.runtimeId);
    else await this.cancelRun(turnId);
    return ended;
  }

  /**
   * Ask one runtime to install OpenShell on its host and wait for the outcome.
   *
   * The default is the local runtime when it is connected, because that is the
   * machine the desktop app and `pnpm dev` start. A caller that knows which
   * runtime reported the harness should pass its id instead.
   */
  installSandbox(runtimeId?: string): Promise<RuntimeRequestResult> {
    return this.requestRuntime({
      runtimeId,
      doing: "installing OpenShell",
      nobody: "No runtime is online, so there is nothing to install OpenShell on.",
      timeoutMs: SANDBOX_INSTALL_TIMEOUT_MS,
      timeoutDetail: "The runtime did not finish installing OpenShell within 20 minutes.",
      message: (requestId) => ({ type: "sandbox.install", requestId }),
    });
  }

  /**
   * Re-read a harness's live model list on the runtime that owns it.
   *
   * A request scoped to one runtime keeps multi-machine installs honest: the
   * machine that reported a broken harness is the one whose retry matters.
   */
  refreshModels(harnessId?: string, runtimeId?: string): Promise<RuntimeRequestResult> {
    return this.requestRuntime({
      runtimeId,
      doing: "refreshing models",
      nobody: "No runtime is online, so there is no harness model list to refresh.",
      timeoutMs: MODEL_REFRESH_TIMEOUT_MS,
      timeoutDetail:
        "The runtime did not finish refreshing its model list within 30 seconds. Retry, or check the runtime log.",
      message: (requestId) => ({ type: "models.refresh", requestId, ...(harnessId ? { harnessId } : {}) }),
    });
  }

  /**
   * Install one harness CLI on a runtime's machine (Settings → Computers).
   * The runtime re-registers before it answers, so the harness is already
   * listed when this resolves.
   */
  installHarness(runtimeId: string, harnessId: string): Promise<RuntimeRequestResult> {
    return this.requestRuntime({
      runtimeId,
      doing: `installing ${harnessId}`,
      nobody: "",
      timeoutMs: HARNESS_INSTALL_TIMEOUT_MS,
      timeoutDetail: "The computer did not finish installing the harness within 10 minutes. Check its worker log.",
      message: (requestId) => ({ type: "harness.install", requestId, harnessId }),
    });
  }

  /**
   * Run one playbook command in a workstream's checkout on the runtime that
   * holds it (the one that ran the workstream last, else any online runtime).
   *
   * A runtime that fetches its own checkout (`git` transport) resolves the
   * path itself; a shared data directory is addressed by `workspace`.
   */
  execInWorkspace(input: {
    runtimeId?: string | null;
    workstreamId: string;
    action: "test" | "run" | "fake" | "real" | "capture";
    command: string;
    workspace?: string;
    /**
     * `workspace` is a checkout recorded on the target runtime's own computer
     * (`repo_local_sources`), so it is sent whatever the runtime's transport.
     */
    workspaceOnRuntime?: boolean;
    route?: string;
    /** Bound one capture to the run step that asked for it. */
    timeoutMs?: number;
    /** Prepare the checkout first; only for a runtime that advertised `checkoutOnDemand`. */
    checkout?: WorkspaceCheckout;
    onProgress?: (detail: string) => void;
  }): Promise<RuntimeRequestResult> {
    const target = input.runtimeId ? this.sockets.get(input.runtimeId) : undefined;
    const shared = input.workspaceOnRuntime || (target ? target.mode !== "git" : true);
    const timeoutMs = input.timeoutMs ?? WORKSPACE_EXEC_TIMEOUT_MS;
    const minutes = Math.max(1, Math.round(timeoutMs / 60_000));
    return this.requestRuntime({
      runtimeId: target && target.ws.readyState === WebSocket.OPEN ? input.runtimeId! : undefined,
      doing: `running the ${input.action} command`,
      nobody: "No runtime is online, so there is no checkout to run this in.",
      timeoutMs,
      timeoutDetail: `The runtime did not finish the command within ${minutes} minute${minutes === 1 ? "" : "s"}.`,
      ...(input.onProgress ? { onProgress: input.onProgress } : {}),
      message: (requestId) => ({
        type: "workspace.exec",
        requestId,
        workstreamId: input.workstreamId,
        action: input.action,
        command: input.command,
        detached: input.action !== "test" && input.action !== "capture",
        ...(shared && input.workspace ? { workspace: input.workspace } : {}),
        ...(input.route ? { route: input.route } : {}),
        ...(input.checkout ? { checkout: input.checkout } : {}),
      }),
    });
  }

  /**
   * Whether a runtime is connected, approved and runs investigation commands:
   * `null` when it can, otherwise why not, in words for the agent.
   */
  investigateUnavailable(runtimeId: string): string | null {
    const entry = this.sockets.get(runtimeId);
    if (!entry || entry.ws.readyState !== WebSocket.OPEN) return `The computer ${runtimeId} is not online. Ask the user to start Autopilot's worker there.`;
    if (!entry.approved) return `The computer ${runtimeId} is not approved yet; the user approves it in Settings › Computers.`;
    if (!entry.investigate) return `The worker on ${runtimeId} is too old to investigate; it updates itself to the latest main, or the user updates it.`;
    return null;
  }

  /** Why a runtime cannot run a live-system command with a grant's credential now, or null when it can. */
  investigateLiveUnavailable(runtimeId: string): string | null {
    const unavailable = this.investigateUnavailable(runtimeId);
    if (unavailable) return unavailable;
    const entry = this.sockets.get(runtimeId)!;
    if (!entry.investigateLive) return `The worker on ${runtimeId} is too old to use a grant's credential; it updates itself to the latest main, or the user updates it.`;
    return null;
  }

  /** Runtimes that are connected now, by id. */
  onlineRuntimeIds(): Set<string> {
    return new Set([...this.sockets.values()].filter((entry) => entry.ws.readyState === WebSocket.OPEN).map((entry) => entry.runtimeId));
  }

  /**
   * Run one investigation command on a runtime, outside any checkout, and
   * wait for its result. `stream` sends each output line to `onProgress`
   * while it runs; `requestId` lets `stopInvestigation` end it.
   */
  investigateExec(input: {
    runtimeId: string;
    command: string;
    cwd?: string | null;
    timeoutMs: number;
    stream?: boolean;
    env?: Record<string, string>;
    credentials?: Array<{ envVar: string; ciphertext: CredentialCiphertext }>;
    requestId?: string;
    onProgress?: (line: string) => void;
  }): Promise<RuntimeRequestResult> {
    const unavailable = input.credentials?.length ? this.investigateLiveUnavailable(input.runtimeId) : this.investigateUnavailable(input.runtimeId);
    if (unavailable) return Promise.resolve({ ok: false, detail: unavailable });
    const seconds = Math.max(1, Math.round(input.timeoutMs / 1000));
    return this.requestRuntime({
      runtimeId: input.runtimeId,
      ...(input.requestId ? { requestId: input.requestId } : {}),
      doing: "running an investigation command",
      nobody: "No runtime is online.",
      // A little longer than the worker's own limit, so its answer (with the output so far) arrives first.
      timeoutMs: input.timeoutMs + 15_000,
      timeoutDetail: `The computer did not answer within ${seconds} seconds.`,
      ...(input.onProgress ? { onProgress: input.onProgress } : {}),
      message: (requestId) => ({
        type: "investigate.exec",
        requestId,
        command: input.command,
        ...(input.cwd ? { cwd: input.cwd } : {}),
        timeoutMs: input.timeoutMs,
        stream: input.stream === true,
        ...(input.env ? { env: input.env } : {}),
        ...(input.credentials?.length ? { credentials: input.credentials } : {}),
      }),
    });
  }

  /**
   * One operation on a run's virtual desktop, on the computer the run is on.
   * Never sent elsewhere: a desktop must not start on another computer, and
   * never on the user's own screen.
   */
  desktopExec(input: {
    runtimeId: string;
    /** The run whose desktop it is; empty for a viewer operation. */
    runId: string;
    /** The workstream whose kept desktop a viewer operation is about. */
    workstreamId?: string;
    op: VirtualDesktopOp | VirtualDesktopViewerOp;
    kind: VirtualDesktopKind;
    image: string;
    args: Record<string, unknown>;
    timeoutMs: number;
  }): Promise<RuntimeRequestResult> {
    const entry = this.sockets.get(input.runtimeId);
    if (!entry || entry.ws.readyState !== WebSocket.OPEN) {
      return Promise.resolve({ ok: false, detail: `The computer ${input.runtimeId} this run is on is not connected, so no virtual desktop can start.` });
    }
    // A kept desktop is opened on the computer it was kept on, whatever kind the project asks for now.
    const missing = isViewerOp(input.op) ? entry.desktopKinds.length === 0 : !entry.desktopKinds.includes(input.kind);
    if (missing) {
      const what = entry.desktopKinds.length ? `a ${input.kind} virtual desktop` : "a virtual desktop";
      return Promise.resolve({
        ok: false,
        detail: `The worker on ${input.runtimeId} is too old to run ${what}; it updates itself to the latest main, or the user updates it. Nothing was started on the user's own screen.`,
      });
    }
    const seconds = Math.max(1, Math.round(input.timeoutMs / 1000));
    return this.requestRuntime({
      runtimeId: input.runtimeId,
      doing: `running desktop ${input.op}`,
      nobody: "No runtime is online.",
      // A little longer than the worker's own limit, so its answer arrives first.
      timeoutMs: input.timeoutMs + 15_000,
      timeoutDetail: `The computer did not answer desktop ${input.op} within ${seconds} seconds.`,
      message: (requestId) => ({
        type: "desktop.exec",
        requestId,
        runId: input.runId,
        workstreamId: input.workstreamId ?? "",
        op: input.op,
        kind: input.kind,
        image: input.image,
        args: input.args,
        timeoutMs: input.timeoutMs,
      }),
    });
  }

  /** End a running `investigateExec`; its result arrives with the output so far. */
  stopInvestigation(runtimeId: string, requestId: string): boolean {
    const entry = this.sockets.get(runtimeId);
    if (!entry || entry.ws.readyState !== WebSocket.OPEN) return false;
    this.send(entry.ws, { type: "investigate.stop", requestId });
    return true;
  }

  /**
   * Send one request to a runtime and wait for its result message.
   *
   * Without a runtime id the local runtime is preferred, because that is the
   * machine the desktop app and `pnpm dev` start.
   */
  private requestRuntime(options: {
    runtimeId?: string;
    /** Use this id, so the caller can address the request later (`investigate.stop`). */
    requestId?: string;
    doing: string;
    nobody: string;
    timeoutMs: number;
    timeoutDetail: string;
    onProgress?: (detail: string) => void;
    message: (requestId: string) => ControlToWorker;
  }): Promise<RuntimeRequestResult> {
    const open = [...this.sockets.values()].filter((entry) => entry.ws.readyState === WebSocket.OPEN);
    const target = options.runtimeId
      ? open.find((entry) => entry.runtimeId === options.runtimeId)
      : (open.find((entry) => entry.runtimeId === "rt_local") ?? open[0]);
    if (!target) {
      return Promise.resolve({
        ok: false,
        detail: options.runtimeId
          ? `Runtime ${options.runtimeId} is not online. Reconnect it and try again.`
          : options.nobody,
      });
    }
    const requestId = options.requestId ?? randomUUID();
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.runtimeRequests.delete(requestId);
        resolve({ ok: false, detail: options.timeoutDetail });
      }, options.timeoutMs);
      timer.unref?.();
      this.runtimeRequests.set(requestId, {
        runtimeId: target.runtimeId,
        doing: options.doing,
        resolve,
        timer,
        ...(options.onProgress ? { onProgress: options.onProgress } : {}),
      });
      try {
        this.send(target.ws, options.message(requestId));
      } catch (err) {
        this.runtimeRequests.delete(requestId);
        clearTimeout(timer);
        resolve({ ok: false, detail: err instanceof Error ? err.message : String(err) });
      }
    });
  }

  /** The waiter for a result from this runtime, removed from the table; null when unknown. */
  private takeRuntimeRequest(requestId: string, runtimeId: string | null): RuntimeRequestWaiter | null {
    const pending = this.runtimeRequests.get(requestId);
    if (!pending || pending.runtimeId !== runtimeId) return null;
    this.runtimeRequests.delete(requestId);
    clearTimeout(pending.timer);
    return pending;
  }

  private send(ws: WorkerSocket, msg: ControlToWorker) {
    if (ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(msg));
  }

  private async onConnection(ws: WebSocket) {
    let runtimeId: string | null = null;

    ws.on("message", async (raw: Buffer) => {
      let msg: WorkerToControl;
      try {
        msg = JSON.parse(String(raw));
      } catch {
        return;
      }
      try {
        if (msg.type === "hello") {
          const runtime = await this.db.one<Row>(`select * from runtimes where id = $1`, [msg.runtimeId]);
          if (
            typeof msg.runtimeId !== "string" ||
            !/^[A-Za-z0-9_.-]{1,64}$/.test(msg.runtimeId) ||
            !workerAuthorized(this.auth, String(msg.token ?? ""), runtime ? String(runtime.token ?? "") : null)
          ) {
            this.send(ws, { type: "error", message: "invalid runtime credentials" });
            ws.close(4001, "unauthorized");
            return;
          }
          const identity = await claimRuntimeIdentity(this.db, runtime, {
            runtimeId: msg.runtimeId,
            name: String(msg.name ?? msg.runtimeId),
            host: String(msg.host ?? ""),
            os: String(msg.os ?? ""),
            arch: String(msg.arch ?? ""),
            publicKey: msg.publicKey,
            fingerprint: msg.fingerprint,
          });
          if (!identity.ok) {
            // The shared token was valid, but this device has no acceptable
            // identity: never enroll it, and never let a rejected key back in.
            console.warn(`[api] refused runtime ${msg.runtimeId}: ${identity.reason}`);
            this.send(ws, { type: "error", message: identity.reason });
            ws.close(4003, "runtime not approved");
            return;
          }
          if (identity.log) {
            if (identity.state === "pending" || identity.keyChanged) console.warn(identity.log);
            else console.log(identity.log);
          }
          // One runtime id is one worker process. A second process under the
          // same id (an agent that started a dev worker with the worker's own
          // environment, a copied config) would otherwise take over the id on
          // every hello and interrupt the first one's runs as a "restart". A
          // restarted process is told apart by its old socket: that one is
          // closed, or no longer answers a ping.
          const rival = this.sockets.get(msg.runtimeId);
          const incoming = typeof msg.incarnation === "string" ? msg.incarnation.trim().slice(0, 64) : "";
          if (
            rival &&
            rival.ws !== ws &&
            rival.ws instanceof WebSocket &&
            rival.incarnation &&
            incoming &&
            rival.incarnation !== incoming &&
            (await socketAnswers(rival.ws, DUPLICATE_PING_MS))
          ) {
            console.warn(`[api] refused a second worker process for runtime ${msg.runtimeId}; another process holds it`);
            this.send(ws, {
              type: "error",
              message: `runtime ${msg.runtimeId} is already connected from another worker process; give this one its own RUNTIME_ID`,
            });
            ws.close(DUPLICATE_RUNTIME_CLOSE, "runtime already connected");
            return;
          }
          runtimeId = msg.runtimeId;
          // A runtime restart loses its in-process catalog cache. Keep the
          // last known good list in the control plane instead of replacing it
          // with an empty error; the UI labels the result stale.
          const capabilities = preserveLastKnownCatalogs(runtime?.capabilities, msg.capabilities);
          await this.db.rows(
            `update runtimes set status='online', last_seen=now(), host=$2, os=$3, arch=$4, capabilities=$5::jsonb, name=$6,
               machine_id=coalesce($7, machine_id) where id=$1`,
            [
              msg.runtimeId,
              msg.host,
              msg.os,
              msg.arch,
              JSON.stringify(capabilities),
              msg.name,
              typeof msg.machineId === "string" && msg.machineId.trim() ? msg.machineId.trim().slice(0, 80) : null,
            ],
          );
          await this.register(ws, msg, runtime, identity.approved, async () => {
            const delivery = identity.approved
              ? await this.vaultDeliveryFor(msg.runtimeId, identity.fingerprint)
              : {};
            this.send(ws, {
              type: "hello.ok",
              runtimeId: msg.runtimeId,
              heartbeatMs: HEARTBEAT_MS,
              protocol: WORKER_PROTOCOL_VERSION,
              ...(this.workspaceProbe ? { workspaceProbe: this.workspaceProbe.path } : {}),
              approval: {
                state: identity.state,
                fingerprint: identity.fingerprint,
                keyChanged: identity.keyChanged,
              },
              ...delivery,
            });
            // After the hello so an older worker, which ignores the message, is unaffected.
            if (identity.approved) this.send(ws, { type: "plugins.update", plugins: this.workerPlugins() });
          });
          return;
        }
        if (!runtimeId) return;
        await this.onWorkerMessage(ws, runtimeId, msg);
      } catch (err) {
        this.send(ws, { type: "error", message: err instanceof Error ? err.message : String(err) });
      }
    });

    ws.on("close", () => {
      if (runtimeId) void this.onSocketClosed(ws, runtimeId, true);
    });
  }

  /**
   * The Rust server admitted a hello and sent `hello.ok`: hold the connection
   * as this hub's own and take back the runs its worker still has.
   */
  private async onLinkedHello(socket: LinkSocket, approved: boolean, text: string) {
    let msg: Extract<WorkerToControl, { type: "hello" }>;
    try {
      msg = JSON.parse(text);
    } catch {
      return;
    }
    socket.runtimeId = msg.runtimeId;
    try {
      const runtime = await this.db.one<Row>(`select * from runtimes where id = $1`, [msg.runtimeId]);
      await this.register(socket, msg, runtime, approved, async () => {});
    } catch (err) {
      this.send(socket, { type: "error", message: err instanceof Error ? err.message : String(err) });
    }
  }

  /** A frame from a worker the Rust server holds, after its hello. */
  private async onWorkerFrame(socket: LinkSocket, runtimeId: string, text: string) {
    let msg: WorkerToControl;
    try {
      msg = JSON.parse(text);
    } catch {
      return;
    }
    await socket.registered;
    try {
      await this.onWorkerMessage(socket, runtimeId, msg);
    } catch (err) {
      this.send(socket, { type: "error", message: err instanceof Error ? err.message : String(err) });
    }
  }

  /**
   * Hold an admitted connection: its slots, transports and approval, then
   * the runs it is still running. `greet` sends what the worker is told
   * before its runs are adopted.
   */
  private async register(
    ws: WorkerSocket,
    msg: Extract<WorkerToControl, { type: "hello" }>,
    runtime: Row | null,
    approved: boolean,
    greet: () => Promise<void>,
  ) {
    // A worker re-registers on rescan and after a reconnect. Keep its
    // in-flight count: resetting to 0 would over-admit work.
    const existing = this.sockets.get(msg.runtimeId);
    const protocol = Math.max(1, Math.floor(Number(msg.capabilities?.protocol)) || 1);
    this.sockets.set(msg.runtimeId, {
      runtimeId: msg.runtimeId,
      ws,
      active: existing?.active ?? (await this.activeOn(msg.runtimeId)),
      max: agentsPerComputer(runtime?.max_concurrent, msg.capabilities, process.env.AUTOPILOT_MAX_CONCURRENT_RUNS),
      mode: existing?.ws === ws ? existing.mode : this.workspaceProbe === null ? "shared" : null,
      transports: advertisedTransports(msg.capabilities as Record<string, unknown>),
      forgeWorkspace: msg.capabilities?.forgeWorkspace === true,
      checkoutOnDemand: msg.capabilities?.checkoutOnDemand === true,
      investigate: msg.capabilities?.investigate === true,
      investigateLive: msg.capabilities?.investigateLive === true,
      desktopKinds: advertisedDesktopKinds(msg.capabilities),
      protocol,
      incarnation:
        typeof msg.incarnation === "string" && msg.incarnation.trim()
          ? msg.incarnation.trim().slice(0, 64)
          : existing?.ws === ws
            ? (existing?.incarnation ?? null)
            : null,
      approved,
    });
    if (protocol < WORKER_PROTOCOL_VERSION && existing?.protocol !== protocol) {
      console.log(`[api] runtime ${msg.runtimeId} speaks worker protocol v${protocol}; upgrade it before protocol v1 support is removed`);
    }
    await greet();

    let adopted = 0;
    if (approved) {
      const incarnation = this.sockets.get(msg.runtimeId)?.incarnation ?? null;
      const activeRuns = Array.isArray(msg.activeRuns) ? msg.activeRuns.filter((runId): runId is string => typeof runId === "string") : null;
      for (const source of this.sources) adopted += (await source.adopt?.(msg.runtimeId, incarnation, activeRuns)) ?? 0;
    }
    // Adoption can release a lease it must not take (a restarted process,
    // or a run the worker finished while disconnected). The slot count is
    // derived from the live leases, not carried over from the old socket,
    // or the replacement worker would look busy forever.
    const active = await this.activeOn(msg.runtimeId);
    const live = this.sockets.get(msg.runtimeId);
    if (live) live.active = active;
    if (adopted > 0) {
      console.warn(`[api] worker ${msg.runtimeId} re-adopted ${adopted} in-flight run(s)`);
    }

    this.store.publish({ kind: "runtime" });
    this.wake();
  }

  /** Everything a worker sends after its hello. */
  private async onWorkerMessage(ws: WorkerSocket, runtimeId: string, msg: WorkerToControl) {
    if (msg.type === "workspace.probe") {
      const entry = this.sockets.get(runtimeId);
      if (!entry || entry.ws !== ws) return;
      const mode = this.modeFor(entry, msg.installId);
      if (mode !== entry.mode) {
        const where = this.workspaceProbe?.path;
        console.log(
          mode === "shared"
            ? `[api] runtime ${runtimeId} shares this data directory; it can take leases`
            : mode === "git"
              ? `[api] runtime ${runtimeId} cannot see this data directory (${where}); it takes leases over git`
              : `[api] runtime ${runtimeId} cannot see this data directory (${where}) and ${
                  this.gitTransport ? "does not support the git workspace transport" : "this control plane cannot serve git"
                }; it stays connected but receives no leases`,
        );
      }
      const becameGit = mode === "git" && entry.mode !== "git";
      entry.mode = mode;
      if (becameGit && entry.approved) void this.releaseFinishedOn(entry);
      if (mode !== "none") this.wake();
      return;
    }

    if (msg.type === "sandbox.install.result") {
      const pending = this.takeRuntimeRequest(msg.requestId, runtimeId);
      if (!pending) return;
      // Persist the fresh report before resolving: the caller often
      // refreshes the harness panel immediately afterwards, and it must
      // not race the runtime's next hello.
      if (msg.sandbox) {
        // A bookkeeping failure must not swallow the install result.
        await this.recordSandbox(runtimeId, msg.sandbox).catch(() => undefined);
        this.store.publish({ kind: "runtime" });
      }
      pending.resolve({ ok: Boolean(msg.ok), detail: String(msg.detail ?? "") });
      return;
    }

    if (msg.type === "harness.install.result") {
      const pending = this.takeRuntimeRequest(msg.requestId, runtimeId);
      if (!pending) return;
      this.store.publish({ kind: "runtime" });
      pending.resolve({ ok: Boolean(msg.ok), detail: String(msg.detail ?? "") });
      return;
    }

    if (msg.type === "models.refresh.result") {
      const pending = this.takeRuntimeRequest(msg.requestId, runtimeId);
      if (!pending) return;
      // Persist the fresh catalogs before resolving: the UI refreshes the
      // harness list immediately afterwards and must not race the next hello.
      if (msg.catalogs && Object.keys(msg.catalogs).length > 0) {
        await this.recordModelCatalogs(runtimeId, msg.catalogs).catch(() => undefined);
        this.store.publish({ kind: "runtime" });
      }
      pending.resolve({ ok: Boolean(msg.ok), detail: String(msg.detail ?? "") });
      return;
    }

    if (msg.type === "workspace.exec.result") {
      const pending = this.takeRuntimeRequest(msg.requestId, runtimeId);
      if (!pending) return;
      pending.resolve({
        ok: Boolean(msg.ok),
        detail: String(msg.detail ?? ""),
        ...(typeof msg.output === "string" ? { output: msg.output } : {}),
        ...(msg.screenshot ? { screenshot: msg.screenshot } : {}),
        ...(typeof msg.checkout === "string" ? { checkout: msg.checkout } : {}),
        ...(typeof msg.exitCode === "number" ? { exitCode: msg.exitCode } : {}),
      });
      return;
    }

    if (msg.type === "workspace.exec.progress") {
      const pending = this.runtimeRequests.get(msg.requestId);
      if (pending?.runtimeId === runtimeId) pending.onProgress?.(String(msg.detail ?? ""));
      return;
    }

    if (msg.type === "credentials.report") {
      await this.recordCredentialReadiness(runtimeId, msg.profiles ?? []);
      this.store.publish({ kind: "runtime" });
      return;
    }

    if (msg.type === "credentials.usage") {
      await this.recordProfileUsage(runtimeId, Array.isArray(msg.profiles) ? msg.profiles : []);
      this.store.publish({ kind: "runtime" });
      return;
    }

    if (msg.type === "broker.token") {
      await this.answerBrokerToken(ws, runtimeId, msg);
      return;
    }

    const leaseMessage = readLeaseMessage(msg);
    if (leaseMessage) {
      await this.onLeaseMessage(ws, runtimeId, leaseMessage, msg as LeaseWireMessage);
      return;
    }
  }

  /**
   * A socket closed. One that a newer one of the same runtime replaced owns
   * nothing. `markOffline` is false when the Rust server, which held it, did.
   */
  private async onSocketClosed(ws: WorkerSocket, runtimeId: string, markOffline: boolean) {
    if (this.sockets.get(runtimeId)?.ws !== ws) return;
    this.sockets.delete(runtimeId);
    for (const [requestId, pending] of [...this.runtimeRequests]) {
      if (pending.runtimeId !== runtimeId) continue;
      this.runtimeRequests.delete(requestId);
      clearTimeout(pending.timer);
      pending.resolve({ ok: false, detail: `The runtime disconnected while ${pending.doing}.` });
    }
    await this.checkoutLeases.endHeldBy(runtimeId).catch(() => undefined);
    if (markOffline) await this.db.rows(`update runtimes set status='offline' where id = $1`, [runtimeId]);
    // A dropped socket is not a dead worker: sockets blip, and a reconnecting
    // worker is usually still running its adapters. Keep the leases and let the
    // TTL decide — a reconnect re-adopts them (see the hello handler), and only
    // a worker that stays away long enough loses its runs.
    const owned = await this.workstream.activeForRuntime(runtimeId);
    if (owned > 0) {
      console.warn(
        `[api] worker ${runtimeId} disconnected with ${owned} run(s) in flight; keeping leases for ${Math.round(WORKSTREAM_LEASE_TTL_MS / 1000)}s`,
      );
    }
    this.store.publish({ kind: "runtime" });
    this.wake();
  }

  /**
   * Heartbeat, event or complete for a lease, in either protocol version.
   *
   * The fence is the same for every surface and version: a message whose lease
   * id, epoch or runtime does not hold the turn, or whose lease expired, writes
   * nothing and gets `stale lease epoch for run <id>`, which makes the worker
   * abandon the run.
   */
  private async onLeaseMessage(
    ws: WorkerSocket,
    runtimeId: string,
    { kind, agent }: NonNullable<ReturnType<typeof readLeaseMessage>>,
    msg: LeaseWireMessage,
  ) {
    const source = agent ? this.sourceFor(agent) : undefined;
    if (!agent || !source) {
      this.send(ws, { type: "error", message: `unknown chat surface ${String(msg.surface)} for run ${msg.runId}` });
      return;
    }
    const { type: _type, surface: _surface, output, artifact, event, ...fields } = msg;
    let ended: ChatRef | null = null;
    try {
      if (kind === "heartbeat") await source.onHeartbeat(runtimeId, { runId: fields.runId, leaseId: fields.leaseId, epoch: fields.epoch });
      else if (kind === "event") await source.onEvent(runtimeId, { runId: fields.runId, leaseId: fields.leaseId, epoch: fields.epoch, event: event! });
      else ended = await source.onComplete(runtimeId, { ...fields, output: output ?? artifact } as LeaseCompleteMessage);
    } catch (err) {
      if (err instanceof StaleLeaseError) {
        this.send(ws, { type: "error", message: `stale lease epoch for run ${msg.runId}` });
        return;
      }
      throw err;
    }
    if (kind !== "complete") return;
    const entry = this.sockets.get(runtimeId);
    if (entry) entry.active = Math.max(0, entry.active - 1);
    if (ended) this.chatChanged(ended);
    this.wake();
  }

  private chatChanged(ref: ChatRef) {
    this.store.publish({ kind: "chat", surface: ref.surface, id: ref.id } satisfies StreamMessage);
  }

  /**
   * Mint a token for a runtime to read one broker account's allowance. Only an
   * approved connection asks; `mintUsageToken` checks the approval again.
   */
  private async answerBrokerToken(
    ws: WorkerSocket,
    runtimeId: string,
    msg: { requestId?: unknown; profileId?: unknown },
  ) {
    const requestId = typeof msg.requestId === "string" ? msg.requestId : "";
    if (!requestId) return;
    const approved = this.sockets.get(runtimeId)?.approved === true;
    const result = approved
      ? await mintUsageToken(this.db, runtimeId, typeof msg.profileId === "string" ? msg.profileId : "")
      : null;
    // The token goes to this socket only; it is never logged or stored as an event.
    this.send(
      ws,
      result?.ok
        ? {
            type: "broker.token.result",
            requestId,
            ok: true,
            accessToken: result.token.accessToken,
            accountId: result.token.accountId || null,
            planType: result.token.planType,
          }
        : {
            type: "broker.token.result",
            requestId,
            ok: false,
            error: result && !result.ok ? result.error : "This runtime is not approved for subscription accounts.",
          },
    );
  }

  /** Persist the allowance this runtime read for each configured account, never a credential. */
  private async recordProfileUsage(runtimeId: string, reports: Array<{ profileId?: unknown; usage?: unknown }>) {
    if (reports.length === 0) return;
    const row = await this.db.one<Row>(`select capabilities from runtimes where id = $1`, [runtimeId]);
    const reported = row?.capabilities;
    const capabilities = (typeof reported === "string" ? JSON.parse(reported) : reported) ?? {};
    const current =
      capabilities.profileUsage && typeof capabilities.profileUsage === "object"
        ? (capabilities.profileUsage as Record<string, unknown>)
        : {};
    const next = { ...current };
    for (const report of reports) {
      if (typeof report.profileId !== "string" || !report.profileId) continue;
      next[report.profileId] = safeUsage(report.usage);
    }
    await this.db.rows(`update runtimes set capabilities = $2::jsonb where id = $1`, [
      runtimeId,
      JSON.stringify({ ...capabilities, profileUsage: next }),
    ]);
  }

  /** Persist which profile credentials this runtime could decrypt, never their values. */
  private async recordCredentialReadiness(
    runtimeId: string,
    reports: Array<{ profileId?: unknown; ready?: unknown; detail?: unknown }>,
  ) {
    if (reports.length === 0) return;
    const row = await this.db.one<Row>(`select capabilities from runtimes where id = $1`, [runtimeId]);
    const reported = row?.capabilities;
    const capabilities = (typeof reported === "string" ? JSON.parse(reported) : reported) ?? {};
    const current =
      capabilities.credentialProfiles && typeof capabilities.credentialProfiles === "object"
        ? (capabilities.credentialProfiles as Record<string, unknown>)
        : {};
    const checkedAt = new Date().toISOString();
    const next = { ...current };
    for (const report of reports) {
      if (typeof report.profileId !== "string" || !report.profileId) continue;
      next[report.profileId] = {
        ready: report.ready === true,
        detail: typeof report.detail === "string" ? report.detail.slice(0, 500) : null,
        checkedAt,
      };
    }
    await this.db.rows(`update runtimes set capabilities = $2::jsonb where id = $1`, [
      runtimeId,
      JSON.stringify({ ...capabilities, credentialProfiles: next }),
    ]);
  }

  /** Replace just the reported sandbox capability, preserving the rest. */
  /** Replace just the reported model catalogs, preserving every other capability. */
  private async recordModelCatalogs(
    runtimeId: string,
    catalogs: Record<string, HarnessModelCatalog>,
  ) {
    const row = await this.db.one<Row>(`select capabilities from runtimes where id = $1`, [runtimeId]);
    const reported = row?.capabilities;
    const capabilities = (typeof reported === "string" ? JSON.parse(reported) : reported) ?? {};
    const harnesses = Array.isArray(capabilities.harnesses) ? [...capabilities.harnesses] : [];
    for (let index = 0; index < harnesses.length; index += 1) {
      const harness = harnesses[index] as Record<string, unknown>;
      const catalog = catalogs[String(harness?.id ?? "")];
      if (!catalog) continue;
      const previous = harness.models as HarnessModelCatalog | undefined;
      harnesses[index] = { ...harness, models: mergeModelCatalogWithLastKnown(previous, catalog) };
    }
    await this.db.rows(`update runtimes set capabilities = $2::jsonb where id = $1`, [
      runtimeId,
      JSON.stringify({ ...capabilities, harnesses }),
    ]);
  }

  private async recordSandbox(runtimeId: string, sandbox: DetectedSandbox) {
    const row = await this.db.one<Row>(`select capabilities from runtimes where id = $1`, [runtimeId]);
    const reported = row?.capabilities;
    const capabilities = (typeof reported === "string" ? JSON.parse(reported) : reported) ?? {};
    await this.db.rows(`update runtimes set capabilities = $2::jsonb where id = $1`, [
      runtimeId,
      JSON.stringify({ ...capabilities, sandbox }),
    ]);
  }

  /**
   * Tell every approved `git` transport runtime to remove its worktrees for
   * these finished (merged or archived) workstreams. A `shared` runtime works in the control
   * plane's own checkout, which the archive already removed.
   */
  releaseWorkspaces(workstreamIds: string[]): void {
    if (workstreamIds.length === 0) return;
    // A merged, archived or discarded workstream's kept virtual desktop goes with it, on whichever computer kept it.
    // With the Rust run lifecycle the Rust hub sends that itself (`WorkerHub::release_desktops`).
    for (const entry of this.sockets.values()) {
      if (!this.serverChatTurns && entry.approved && entry.desktopKinds.length > 0) this.send(entry.ws, { type: "desktops.release", workstreamIds });
    }
    for (const entry of this.sockets.values()) {
      if (entry.approved && entry.mode === "git") this.send(entry.ws, { type: "workspaces.release", workstreamIds });
    }
  }

  /**
   * A runtime that was away when workstreams were merged or archived still
   * holds their worktrees; send it the most recently finished ones when it
   * connects. Its removal is idempotent, so ids it never checked out cost
   * nothing, and it keeps the worktree of a workstream it is running.
   */
  private async releaseFinishedOn(entry: SocketEntry): Promise<void> {
    const rows = await this.db
      .rows<Row>(
        `select id from workstreams where archived = true or status = 'done'
          order by updated_at desc limit ${FINISHED_RELEASE_LIMIT}`,
      )
      .catch(() => [] as Row[]);
    if (rows.length === 0) return;
    const workstreamIds = rows.map((row) => String(row.id));
    if (entry.desktopKinds.length > 0) this.send(entry.ws, { type: "desktops.release", workstreamIds });
    if (entry.mode === "git") this.send(entry.ws, { type: "workspaces.release", workstreamIds });
  }

  /** An operator approved this runtime; let its live socket take leases. */
  runtimeApproved(runtimeId: string): void {
    const entry = this.sockets.get(runtimeId);
    if (entry) {
      entry.approved = true;
      if (entry.ws.readyState === WebSocket.OPEN) this.send(entry.ws, { type: "plugins.update", plugins: this.workerPlugins() });
      this.wake();
    }
  }

  /** The sealed vault key, credential ciphertexts and broker-held accounts for one approved runtime. */
  private async vaultDeliveryFor(
    runtimeId: string,
    fingerprint: string | null,
  ): Promise<{
    vaultKey: ControlToWorkerVaultKey | null;
    credentials: ControlToWorkerProbe[];
    brokerProfiles: BrokerUsageProfile[];
  }> {
    const [vaultKey, credentials, brokerProfiles] = await Promise.all([
      vaultEnvelopeForRuntime(this.db, runtimeId, fingerprint),
      credentialProbesForRuntime(this.db, runtimeId, fingerprint),
      brokerUsageProfiles(this.db),
    ]);
    return { vaultKey, credentials, brokerProfiles };
  }

  /**
   * Send a fresh vault copy to every approved connection.
   *
   * A runtime that connected before the vault (or a new credential) existed
   * must not wait for a reconnect: the next lease would fail without the key.
   * Pending and rejected sockets get nothing. A runtime whose wrap is missing
   * receives an explicit null so a stale key cannot outlive its approval.
   */
  async pushVault(): Promise<void> {
    if (this.link) {
      this.link.pushVault();
      return;
    }
    for (const entry of [...this.sockets.values()]) {
      if (!entry.approved || entry.ws.readyState !== WebSocket.OPEN) continue;
      const row = await this.db.one<Row>(`select fingerprint from runtimes where id = $1`, [entry.runtimeId]);
      const delivery = await this.vaultDeliveryFor(entry.runtimeId, row?.fingerprint ? String(row.fingerprint) : null);
      this.send(entry.ws, { type: "vault.update", ...delivery });
    }
  }

  /**
   * Recover committed runtime decisions, including notifications missed
   * while the bridge was disconnected. An old notification is only a hint:
   * the persisted approval and limit are always authoritative.
   */
  async reconcileRuntimes(runtimeId?: string): Promise<void> {
    const entries = [...this.sockets.values()].filter((entry) => !runtimeId || entry.runtimeId === runtimeId);
    if (!entries.length) return;
    const rows = await this.db.rows<Row>(
      `select id, approval_state, max_concurrent, capabilities from runtimes where id = any($1)`,
      [entries.map((entry) => entry.runtimeId)],
    );
    const stored = new Map(rows.map((row) => [String(row.id), row]));
    for (const entry of entries) {
      // A new hello may have replaced this connection during the read.
      if (this.sockets.get(entry.runtimeId) !== entry) continue;
      const row = stored.get(entry.runtimeId);
      entry.max = agentsPerComputer(row?.max_concurrent, row?.capabilities, process.env.AUTOPILOT_MAX_CONCURRENT_RUNS);
      // The Rust server, which holds linked sockets, acts on approval itself.
      if (this.link) continue;
      if (row?.approval_state === "approved") {
        if (!entry.approved) this.runtimeApproved(entry.runtimeId);
      } else if (row?.approval_state === "removed") {
        this.disconnectRuntime(entry.runtimeId, 4004, "runtime removed");
      } else if (row?.approval_state === "rejected") {
        this.disconnectRuntime(entry.runtimeId, 4003, "runtime rejected");
      } else if (entry.approved || !row) {
        this.disconnectRuntime(entry.runtimeId, 4003, "runtime not approved");
      }
    }
    this.wake();
  }

  /**
   * A `runtime-control` notification from the Rust server. When it holds the
   * sockets it has already acted on the decision and pushed the vault, so
   * only the limit, which this side keeps, is reread.
   */
  async onRuntimeControl(message: RuntimeControlMessage): Promise<void> {
    // With the run lifecycle there, the Rust hub hears these on the bridge and tells the workers itself.
    if (message.action === "cancel-run") {
      if (!this.serverChatTurns) await this.cancelRun(message.runId);
      return;
    }
    if (message.action === "release-workspaces") {
      if (!this.serverChatTurns) this.releaseWorkspaces(message.workstreamIds);
      return;
    }
    if (message.action === "push-vault") {
      if (!this.link) await this.pushVault();
      return;
    }
    await this.reconcileRuntimes(message.runtimeId);
  }

  /** After the stream bridge reconnects: catch up on decisions whose notification was missed. */
  async onBridgeReconnected(): Promise<void> {
    await this.reconcileRuntimes();
    if (!this.link) await this.pushVault();
  }

  private workerPlugins: () => WorkerPluginPackage[] = () => [];

  /** Where the worker halves of the installed plugins come from. */
  setWorkerPlugins(provider: () => WorkerPluginPackage[]): void {
    this.workerPlugins = provider;
  }

  /** Send every approved runtime the installed plugins it may load. An unapproved runtime gets no plugin code. */
  pushWorkerPlugins(): void {
    if (this.link) {
      this.link.plugins(this.workerPlugins());
      return;
    }
    for (const entry of [...this.sockets.values()]) {
      if (!entry.approved || entry.ws.readyState !== WebSocket.OPEN) continue;
      this.send(entry.ws, { type: "plugins.update", plugins: this.workerPlugins() });
    }
  }

  /** An operator rejected or removed this runtime; disconnect it immediately. */
  disconnectRuntime(runtimeId: string, code: number, reason: string): void {
    const entry = this.sockets.get(runtimeId);
    if (!entry) return;
    entry.approved = false;
    try {
      entry.ws.close(code, reason);
    } catch {
      /* already closing */
    }
    this.wake();
  }

  private async tick() {
    if (this.ticking) {
      this.schedule(10);
      return;
    }
    this.ticking = true;
    try {
      for (const source of this.sources) {
        let ended: EndedTurn[] = [];
        try {
          ended = await source.expire();
        } catch (err) {
          console.warn(`[api] expiring ${source.surface} turns failed: ${err instanceof Error ? err.message : String(err)}`);
        }
        for (const turn of ended) this.turnEnded(turn, false);
      }
      if (this.dispatchPending && this.link) {
        this.dispatchPending = false;
        this.link.wake();
      } else if (this.dispatchPending) {
        this.dispatchPending = false;
        // Drain every idle worker; stop as soon as the queue or fleet is empty.
        for (let granted = 0; granted < 10 && (await this.dispatch()); granted += 1) {
          /* dispatch returns true when it granted a lease */
        }
      }
    } catch {
      // A failed pass must not lose the work it was about to grant: ask for
      // another pass shortly instead of waiting for an unrelated wake.
      this.dispatchPending = true;
      this.schedule(2000);
    } finally {
      this.ticking = false;
    }
    if (this.stopped) return;
    if (await this.anyActive()) this.schedule(1000);
    else if (this.dispatchPending) this.schedule(0);
  }

  /** A turn's lease ran out: its slot is free and its chat changed. */
  private turnEnded(turn: EndedTurn, wake = true) {
    const entry = this.sockets.get(turn.runtimeId);
    if (entry) entry.active = Math.max(0, entry.active - 1);
    if (turn.ref) this.chatChanged(turn.ref);
    this.dispatchPending = true;
    if (wake) this.schedule(0);
  }

  private async anyActive(): Promise<boolean> {
    for (const source of this.sources) if ((await source.activeTotal()) > 0) return true;
    return false;
  }

  /** Close out workstream runs no live worker can still be executing (boot). */
  async reconcileOrphanRuns(reason: string): Promise<number> {
    return this.workstream.recover(reason);
  }

  /**
   * Fill every free slot on every open worker: one grant per worker per round,
   * so work spreads across runtimes, with sources taken round-robin
   * (claimFairly) so no surface waits behind another.
   *
   * Returns true when at least one turn was granted, so the caller can drain in
   * a loop until the queue or the fleet is empty.
   */
  private async dispatch(): Promise<boolean> {
    const open = [...this.sockets.values()].filter((entry) => leasable(entry) && entry.active < entry.max);
    if (open.length === 0) return false;

    // Resolve each worker's adapters once, not once per candidate turn.
    const slots: Array<{ entry: (typeof open)[number]; adapters: string[]; drained: boolean }> = [];
    for (const entry of open) {
      const runtime = await this.db.one<Row>(`select capabilities from runtimes where id = $1`, [entry.runtimeId]);
      slots.push({ entry, adapters: (offeredCapabilities(runtime?.capabilities).adapters as string[]) ?? [], drained: false });
    }

    const leasing = [...this.sockets.values()].filter(leasable);
    const pushesToForge = (entry: SocketEntry) => entry.mode === "git" && entry.forgeWorkspace;
    const fleet = { forge: leasing.some(pushesToForge), mirror: leasing.some((entry) => !pushesToForge(entry)) };

    let granted = false;
    for (let progress = true; progress; ) {
      progress = false;
      for (const slot of slots) {
        if (slot.drained || slot.entry.active >= slot.entry.max) continue;
        const transport: WorkspaceTransport = slot.entry.mode === "git" ? "git" : "shared";
        const claim = await claimFairly(
          this.sources,
          this.cursor,
          slot.entry.runtimeId,
          slot.adapters,
          (source, err) => this.leaseFailed(source.surface, err),
          { transport, forgeWorkspace: slot.entry.forgeWorkspace, fleet, incarnation: slot.entry.incarnation ?? undefined },
        );
        if (!claim) {
          slot.drained = true;
          continue;
        }
        this.cursor = claim.cursor;
        this.send(slot.entry.ws, this.leaseFrame(slot.entry, claim.lease));
        this.announceLease(claim.lease);
        granted = true;
        progress = true;
      }
    }
    return granted;
  }

  private leaseFailed(surface: string, err: unknown) {
    console.warn(`[api] could not lease a ${surface} turn: ${err instanceof Error ? err.message : String(err)}`);
  }

  /** Count a granted turn against its runtime and put it the way that runtime reaches the workspace. */
  private leaseFrame(entry: SocketEntry, lease: LeaseGrant): LeaseGrant {
    entry.active += 1;
    // Scratch turns need nothing from the control plane's disk; the
    // marker tells the worker to use its own directory and reach tool
    // endpoints at the address it connected to.
    return entry.mode === "git" ? { ...lease, workspace: { ...lease.workspace, transport: "git" } } : lease;
  }

  private announceLease(lease: LeaseGrant) {
    const leasedSurface = lease.chat ? ChatSurface.safeParse(lease.chat.surface) : null;
    if (leasedSurface?.success) this.chatChanged({ surface: leasedSurface.data, id: lease.workstreamId });
  }

  /** Each connection the Rust server holds, for its dispatcher. */
  private async linkedDispatchState(): Promise<DispatchState[]> {
    const states: DispatchState[] = [];
    for (const entry of this.sockets.values()) {
      if (!(entry.ws instanceof LinkSocket)) continue;
      let turns = 0;
      for (const source of this.sources) {
        if (source === this.workstream || (source === this.supervisor && this.supervisor.serverOwned)) continue;
        turns += await source.activeForRuntime(entry.runtimeId);
      }
      states.push({ runtimeId: entry.runtimeId, conn: entry.ws.conn, mode: entry.mode, turns });
    }
    return states;
  }

  /**
   * Lease what the Rust server's dispatcher chose: a turn of one source for
   * one connection, or one queued workstream run. Null when it cannot be had now.
   */
  private async grantLinked(request: GrantRequest): Promise<LeaseGrant | null> {
    const entry = this.sockets.get(request.runtimeId);
    const source = this.sources.find((candidate) => candidate.surface === request.source);
    if (!entry || !(entry.ws instanceof LinkSocket) || entry.ws.conn !== request.conn || !source) return null;
    const options: ClaimOptions = {
      transport: request.transport,
      forgeWorkspace: request.forgeWorkspace,
      fleet: request.fleet,
      ...(request.incarnation ? { incarnation: request.incarnation } : {}),
    };
    let lease: LeaseGrant | null;
    try {
      lease =
        source === this.workstream && request.runId
          ? await this.workstream.claimRun(request.runtimeId, request.runId, options)
          : await source.claimNext(request.runtimeId, request.adapters, options);
    } catch (err) {
      this.leaseFailed(source.surface, err);
      throw err;
    }
    if (!lease) return null;
    const frame = this.leaseFrame(entry, lease);
    this.announceLease(lease);
    return frame;
  }
}
