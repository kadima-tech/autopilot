import type { DesignAgentService } from "./design-agent";
import type { Server } from "node:http";
import { randomUUID } from "node:crypto";
import type { PlanningService } from "./planning";
import { WebSocket, WebSocketServer } from "ws";
import type { AgentToolAccess, ControlToWorker, DetectedSandbox, EventInput, HarnessModelCatalog, WorkerToControl } from "@autopilot/contracts";
import { WORKER_PROTOCOL_VERSION, leaseChat, parseEvent, readLeaseMessage } from "@autopilot/contracts";
import type { Db } from "../db";
import { type AuthConfig, workerAuthorized } from "./auth";
import type { CommandService } from "./commands";
import { buildWorkerKickoffTask } from "./design-handoff";
import { attachmentPayloads } from "./attachments";
import { newId } from "./ids";
import { StaleLeaseError } from "./lease-fence";
import { profilePayload } from "./harness-profiles";
import { mergeModelCatalogWithLastKnown } from "./model-selection";
import { providerForRemote } from "./providers";
import type { RepoManager } from "./repo-manager";
import type { EventStore, StreamMessage } from "./store";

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
  return { ...incoming, harnesses };
}

interface Lease {
  leaseId: string;
  runId: string;
  runtimeId: string;
  workstreamId: string;
  epoch: number;
  expiresAt: number;
}

interface SandboxInstallWaiter {
  runtimeId: string;
  resolve: (result: { ok: boolean; detail: string }) => void;
  timer: NodeJS.Timeout;
}

interface ModelRefreshWaiter {
  runtimeId: string;
  harnessId: string | null;
  resolve: (result: { ok: boolean; detail: string }) => void;
  timer: NodeJS.Timeout;
}

const HEARTBEAT_MS = 5000;
/** The installer itself is capped at 15 minutes; leave room for transfer + cleanup. */
const SANDBOX_INSTALL_TIMEOUT_MS = 20 * 60_000;
const MODEL_REFRESH_TIMEOUT_MS = 30_000;

/**
 * How many runs one runtime may execute at once.
 *
 * Every run already has its own worktree and lease, so a runtime never had to be
 * single-flight. Runs on the *same workstream* still serialise: they share one
 * branch and would race the fast-forward back into it.
 */
function maxConcurrentFor(runtimeCapabilities: Record<string, unknown> | null | undefined): number {
  const advertised = Number(runtimeCapabilities?.maxConcurrent);
  if (Number.isFinite(advertised) && advertised > 0) return Math.floor(advertised);
  const configured = Number(process.env.AUTOPILOT_MAX_CONCURRENT_RUNS);
  if (Number.isFinite(configured) && configured > 0) return Math.floor(configured);
  return 4;
}
const LEASE_TTL_MS = 60000;

/**
 * C3 — the worker protocol.
 *
 * Lease + fencing token is the core of it: heartbeats alone cannot stop a
 * resurrected worker from writing, so every write carries the lease epoch and
 * the control plane rejects anything from a stale one.
 */
export class WorkerHub {
  private wss: WebSocketServer | null = null;
  private sockets = new Map<string, { runtimeId: string; ws: WebSocket; active: number; max: number; workspace: boolean | null; protocol: number }>();
  private auth: AuthConfig = { apiToken: null, workerToken: null };
  private workspaceProbe: { path: string; id: string } | null = null;
  private leases = new Map<string, Lease>();
  private inFlight = new Set<string>();
  private sandboxInstalls = new Map<string, SandboxInstallWaiter>();
  private modelRefreshes = new Map<string, ModelRefreshWaiter>();
  private timer: NodeJS.Timeout | null = null;
  private ticking = false;
  private dispatchPending = false;
  private stopped = false;

  /**
   * The hub used to poll the database every 400ms, even with nothing queued.
   * Dispatch is now event-driven: a queued run, a worker connecting, or a
   * lease finishing wakes it. The only recurring timer is a once-a-second
   * in-memory lease-expiry check while a lease is actually held.
   */
  private readonly onStoreMessage = (msg: StreamMessage) => {
    if ((msg.kind === "event" && msg.event.type === "run.queued") || msg.kind === "planning" || msg.kind === "design") this.wake();
  };

  constructor(
    private db: Db,
    private store: EventStore,
    private commands: CommandService,
    private repos: RepoManager,
    /** Base URL a worker on this machine can reach the control plane on. */
    private apiBaseUrl = process.env.AUTOPILOT_API_URL ?? "http://127.0.0.1:3001",
    private planning?: PlanningService,
    private design?: DesignAgentService,
  ) {}

  /**
   * Without a probe every runtime is assumed to share this filesystem, which is
   * how tests and older embeddings construct the hub.
   */
  configureAccess(auth: AuthConfig, workspaceProbe: { path: string; id: string } | null) {
    this.auth = auth;
    this.workspaceProbe = workspaceProbe;
  }

  attach(server: Server) {
    this.stopped = false;
    this.wss = new WebSocketServer({ server, path: "/api/worker" });
    this.wss.on("connection", (ws) => this.onConnection(ws));
    this.store.bus.on("message", this.onStoreMessage);
    this.wake();
  }

  stop() {
    this.stopped = true;
    this.store.bus.off("message", this.onStoreMessage);
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    for (const pending of this.sandboxInstalls.values()) {
      clearTimeout(pending.timer);
      pending.resolve({ ok: false, detail: "The control plane stopped while installing OpenShell." });
    }
    this.sandboxInstalls.clear();
    for (const pending of this.modelRefreshes.values()) {
      clearTimeout(pending.timer);
      pending.resolve({ ok: false, detail: "The control plane stopped while refreshing models." });
    }
    this.modelRefreshes.clear();
    this.wss?.close();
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

  cancelPlanningRun(runId: string, runtimeId: string | null) {
    if (runtimeId) {
      const entry = this.sockets.get(runtimeId);
      if (entry) { this.send(entry.ws, { type: "cancel", runId }); entry.active = Math.max(0, entry.active - 1); }
    }
    this.wake();
  }

  cancelRun(runId: string) {
    const lease = this.leases.get(runId);
    if (!lease) return;
    const entry = this.sockets.get(lease.runtimeId);
    if (entry && entry.ws.readyState === WebSocket.OPEN) {
      this.send(entry.ws, { type: "cancel", runId });
    }
  }

  /**
   * Ask one runtime to install OpenShell on its host and wait for the outcome.
   *
   * The default is the local runtime when it is connected, because that is the
   * machine the desktop app and `pnpm dev` start. A caller that knows which
   * runtime reported the harness should pass its id instead.
   */
  installSandbox(runtimeId?: string): Promise<{ ok: boolean; detail: string }> {
    const open = [...this.sockets.values()].filter((entry) => entry.ws.readyState === WebSocket.OPEN);
    const target = runtimeId
      ? open.find((entry) => entry.runtimeId === runtimeId)
      : (open.find((entry) => entry.runtimeId === "rt_local") ?? open[0]);
    if (!target) {
      return Promise.resolve({
        ok: false,
        detail: runtimeId
          ? `Runtime ${runtimeId} is not online. Reconnect it and try again.`
          : "No runtime is online, so there is nothing to install OpenShell on.",
      });
    }

    const requestId = randomUUID();
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.sandboxInstalls.delete(requestId);
        resolve({
          ok: false,
          detail: "The runtime did not finish installing OpenShell within 20 minutes.",
        });
      }, SANDBOX_INSTALL_TIMEOUT_MS);
      timer.unref?.();
      this.sandboxInstalls.set(requestId, { runtimeId: target.runtimeId, resolve, timer });
      try {
        this.send(target.ws, { type: "sandbox.install", requestId });
      } catch (err) {
        this.sandboxInstalls.delete(requestId);
        clearTimeout(timer);
        resolve({ ok: false, detail: err instanceof Error ? err.message : String(err) });
      }
    });
  }

  /**
   * Re-read a harness's live model list on the runtime that owns it.
   *
   * A request scoped to one runtime keeps multi-machine installs honest: the
   * machine that reported a broken harness is the one whose retry matters.
   */
  refreshModels(harnessId?: string, runtimeId?: string): Promise<{ ok: boolean; detail: string }> {
    const open = [...this.sockets.values()].filter((entry) => entry.ws.readyState === WebSocket.OPEN);
    const target = runtimeId
      ? open.find((entry) => entry.runtimeId === runtimeId)
      : (open.find((entry) => entry.runtimeId === "rt_local") ?? open[0]);
    if (!target) {
      return Promise.resolve({
        ok: false,
        detail: runtimeId
          ? `Runtime ${runtimeId} is not online. Reconnect it and retry.`
          : "No runtime is online, so there is no harness model list to refresh.",
      });
    }

    const requestId = randomUUID();
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.modelRefreshes.delete(requestId);
        resolve({
          ok: false,
          detail: "The runtime did not finish refreshing its model list within 30 seconds. Retry, or check the runtime log.",
        });
      }, MODEL_REFRESH_TIMEOUT_MS);
      timer.unref?.();
      this.modelRefreshes.set(requestId, {
        runtimeId: target.runtimeId,
        harnessId: harnessId ?? null,
        resolve,
        timer,
      });
      try {
        this.send(target.ws, {
          type: "models.refresh",
          requestId,
          ...(harnessId ? { harnessId } : {}),
        });
      } catch (err) {
        this.modelRefreshes.delete(requestId);
        clearTimeout(timer);
        resolve({ ok: false, detail: err instanceof Error ? err.message : String(err) });
      }
    });
  }

  private send(ws: WebSocket, msg: ControlToWorker) {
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
          if (!runtime) {
            // Enrolled by the shared secret. The stored token is never accepted while auth is on.
            await this.db.rows(
              `insert into runtimes (id, name, host, os, arch, capabilities, status, token)
               values ($1,$2,$3,$4,$5,'{}'::jsonb,'offline',$6) on conflict (id) do nothing`,
              [msg.runtimeId, msg.name, msg.host, msg.os, msg.arch, randomUUID()],
            );
            console.log(`[api] enrolled runtime ${msg.runtimeId} (${msg.host})`);
          }
          runtimeId = msg.runtimeId;
          // A runtime restart loses its in-process catalog cache. Keep the
          // last known good list in the control plane instead of replacing it
          // with an empty error; the UI labels the result stale.
          const capabilities = preserveLastKnownCatalogs(runtime?.capabilities, msg.capabilities);
          await this.db.rows(
            `update runtimes set status='online', last_seen=now(), host=$2, os=$3, arch=$4, capabilities=$5::jsonb, name=$6 where id=$1`,
            [msg.runtimeId, msg.host, msg.os, msg.arch, JSON.stringify(capabilities), msg.name],
          );
          // A worker re-registers on rescan and after a reconnect. Keep its
          // in-flight count: resetting to 0 would over-admit work.
          const existing = this.sockets.get(msg.runtimeId);
          const protocol = Math.max(1, Math.floor(Number(msg.capabilities?.protocol)) || 1);
          this.sockets.set(msg.runtimeId, {
            runtimeId: msg.runtimeId,
            ws,
            active: existing?.active ?? (this.planning?.activeForRuntime(msg.runtimeId) ?? 0) + (this.design?.activeForRuntime(msg.runtimeId) ?? 0),
            max: maxConcurrentFor(msg.capabilities as Record<string, unknown>),
            workspace: existing?.ws === ws ? existing.workspace : this.workspaceProbe === null ? true : null,
            protocol,
          });
          if (protocol < WORKER_PROTOCOL_VERSION && existing?.protocol !== protocol) {
            console.log(`[api] runtime ${msg.runtimeId} speaks worker protocol v${protocol}; upgrade it before protocol v1 support is removed`);
          }
          this.send(ws, {
            type: "hello.ok",
            runtimeId: msg.runtimeId,
            heartbeatMs: HEARTBEAT_MS,
            protocol: WORKER_PROTOCOL_VERSION,
            ...(this.workspaceProbe ? { workspaceProbe: this.workspaceProbe.path } : {}),
          });

          // Re-adopt runs this runtime is still executing. A reconnect can arrive
          // after the socket blipped while the adapters kept working; without
          // this, their next event would be rejected as a stale lease and the
          // work would be thrown away.
          const inFlight = await this.db.rows<Row>(
            `select l.id as lease_id, l.run_id, l.epoch, r.workstream_id
               from leases l
               join runs r on r.id = l.run_id
              where l.runtime_id = $1 and l.status = 'active' and l.expires_at > now()
                and r.status in ('leased','running')`,
            [msg.runtimeId],
          );
          for (const row of inFlight) {
            if (this.leases.has(String(row.run_id))) continue;
            this.leases.set(String(row.run_id), {
              leaseId: String(row.lease_id),
              runId: String(row.run_id),
              runtimeId: msg.runtimeId,
              workstreamId: String(row.workstream_id),
              epoch: Number(row.epoch),
              expiresAt: Date.now() + LEASE_TTL_MS,
            });
          }
          if (inFlight.length > 0) {
            console.warn(`[api] worker ${msg.runtimeId} re-adopted ${inFlight.length} in-flight run(s)`);
          }

          this.store.bus.emit("message", { kind: "runtime" });
          this.wake();
          return;
        }
        if (!runtimeId) return;

        if (msg.type === "workspace.probe") {
          const entry = this.sockets.get(runtimeId);
          if (!entry || entry.ws !== ws) return;
          const shared = this.workspaceProbe === null || msg.installId === this.workspaceProbe.id;
          if (shared !== entry.workspace) {
            console.log(
              shared
                ? `[api] runtime ${runtimeId} shares this data directory; it can take leases`
                : `[api] runtime ${runtimeId} cannot see this data directory (${this.workspaceProbe?.path}); it stays connected but receives no leases`,
            );
          }
          entry.workspace = shared;
          if (shared) this.wake();
          return;
        }

        if (msg.type === "sandbox.install.result") {
          const pending = this.sandboxInstalls.get(msg.requestId);
          if (!pending || pending.runtimeId !== runtimeId) return;
          this.sandboxInstalls.delete(msg.requestId);
          clearTimeout(pending.timer);
          // Persist the fresh report before resolving: the caller often
          // refreshes the harness panel immediately afterwards, and it must
          // not race the runtime's next hello.
          if (msg.sandbox) {
            // A bookkeeping failure must not swallow the install result.
            await this.recordSandbox(runtimeId, msg.sandbox).catch(() => undefined);
            this.store.bus.emit("message", { kind: "runtime" });
          }
          pending.resolve({ ok: Boolean(msg.ok), detail: String(msg.detail ?? "") });
          return;
        }

        if (msg.type === "models.refresh.result") {
          const pending = this.modelRefreshes.get(msg.requestId);
          if (!pending || pending.runtimeId !== runtimeId) return;
          this.modelRefreshes.delete(msg.requestId);
          clearTimeout(pending.timer);
          // Persist the fresh catalogs before resolving: the UI refreshes the
          // harness list immediately afterwards and must not race the next hello.
          if (msg.catalogs && Object.keys(msg.catalogs).length > 0) {
            await this.recordModelCatalogs(runtimeId, msg.catalogs).catch(() => undefined);
            this.store.bus.emit("message", { kind: "runtime" });
          }
          pending.resolve({ ok: Boolean(msg.ok), detail: String(msg.detail ?? "") });
          return;
        }

        const leaseMessage = readLeaseMessage(msg);
        if (leaseMessage) {
          await this.onLeaseMessage(ws, runtimeId, leaseMessage, msg as LeaseWireMessage);
          return;
        }
      } catch (err) {
        this.send(ws, { type: "error", message: err instanceof Error ? err.message : String(err) });
      }
    });

    ws.on("close", async () => {
      if (!runtimeId) return;
      this.sockets.delete(runtimeId);
      for (const [requestId, pending] of [...this.sandboxInstalls]) {
        if (pending.runtimeId !== runtimeId) continue;
        this.sandboxInstalls.delete(requestId);
        clearTimeout(pending.timer);
        pending.resolve({ ok: false, detail: "The runtime disconnected while installing OpenShell." });
      }
      for (const [requestId, pending] of [...this.modelRefreshes]) {
        if (pending.runtimeId !== runtimeId) continue;
        this.modelRefreshes.delete(requestId);
        clearTimeout(pending.timer);
        pending.resolve({ ok: false, detail: "The runtime disconnected while refreshing its model list." });
      }
      await this.db.rows(`update runtimes set status='offline' where id = $1`, [runtimeId]);
      // A dropped socket is not a dead worker: sockets blip, and a reconnecting
      // worker is usually still running its adapters. Keep the leases and let the
      // TTL decide — a reconnect re-adopts them (see the hello handler), and only
      // a worker that stays away long enough loses its runs.
      const owned = [...this.leases.values()].filter((lease) => lease.runtimeId === runtimeId);
      if (owned.length > 0) {
        console.warn(
          `[api] worker ${runtimeId} disconnected with ${owned.length} run(s) in flight; keeping leases for ${Math.round(LEASE_TTL_MS / 1000)}s`,
        );
      }
      this.store.bus.emit("message", { kind: "runtime" });
      this.wake();
    });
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
    ws: WebSocket,
    runtimeId: string,
    { kind, surface }: NonNullable<ReturnType<typeof readLeaseMessage>>,
    msg: LeaseWireMessage,
  ) {
    const stale = () => this.send(ws, { type: "error", message: `stale lease epoch for run ${msg.runId}` });
    if (!surface) {
      this.send(ws, { type: "error", message: `unknown chat surface ${String(msg.surface)} for run ${msg.runId}` });
      return;
    }

    if (surface === "workstream") {
      const lease = this.leases.get(msg.runId);
      if (!lease || lease.leaseId !== msg.leaseId || lease.epoch !== msg.epoch || lease.runtimeId !== runtimeId) {
        stale();
        return;
      }
      // A streaming run is alive even if its heartbeat timer is late; renew on
      // any traffic so a busy worker is not declared dead mid-run.
      lease.expiresAt = Date.now() + LEASE_TTL_MS;
      if (kind === "heartbeat") {
        await this.db.rows(`update leases set expires_at = now() + interval '60 seconds' where id = $1`, [lease.leaseId]);
        await this.db.rows(`update runtimes set last_seen = now() where id = $1`, [runtimeId]);
        return;
      }
      if (kind === "event") {
        const reported = msg.event!;
        const payload = { runId: msg.runId, ...(reported.payload as Record<string, unknown>) };
        const event = parseEvent({ type: reported.type, payload });
        // The lease already carries the workstream; no per-event run lookup.
        await this.store.append(lease.workstreamId, [event as EventInput], "worker");
        if (reported.type === "session.started") {
          const session = reported.payload as { sessionId?: string; resumable?: boolean };
          // Persisted here, not derived: it is harness state, and the next run
          // on this workstream needs it before it starts.
          await this.db.rows(
            `insert into sessions (id, run_id, harness_session_id, resumable) values ($1,$2,$3,$4)`,
            [newId("sess"), msg.runId, String(session.sessionId ?? ""), session.resumable !== false],
          );
        }
        return;
      }
      this.leases.delete(msg.runId);
      await this.db.rows(`update leases set status = 'completed' where id = $1`, [lease.leaseId]);
      const entry = this.sockets.get(runtimeId);
      if (entry) entry.active = Math.max(0, entry.active - 1);
      await this.commands.completeRun(msg.runId, msg.status!, msg.summary ?? "", msg.error);
      this.store.bus.emit("message", { kind: "runtime" });
      this.wake();
      return;
    }

    let finished: boolean;
    try {
      if (surface === "design") {
        if (!this.design) throw new Error("Design runtime is not registered");
        const { surface: _surface, output, ...rest } = msg;
        finished = await this.design.handle(runtimeId, {
          ...rest,
          type: `design.${kind}`,
          ...(kind === "complete" ? { artifact: output ?? msg.artifact } : {}),
        } as Parameters<DesignAgentService["handle"]>[1]);
      } else {
        if (!this.planning) throw new Error("PM runtime is not registered");
        const { surface: _surface, output: _output, ...rest } = msg;
        finished = await this.planning.handle(runtimeId, { ...rest, type: `planning.${kind}` } as Parameters<PlanningService["handle"]>[1]);
      }
    } catch (err) {
      if (err instanceof StaleLeaseError) {
        stale();
        return;
      }
      throw err;
    }
    if (finished) {
      const entry = this.sockets.get(runtimeId);
      if (entry) entry.active = Math.max(0, entry.active - 1);
      this.wake();
    }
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

  private async tick() {
    if (this.ticking) {
      this.schedule(10);
      return;
    }
    this.ticking = true;
    try {
      if (this.leases.size > 0) await this.expireLeases();
      for (const runtimeId of [...(await this.planning?.expire() ?? []), ...(await this.design?.expire() ?? [])]) {
        const entry = this.sockets.get(runtimeId);
        if (entry) entry.active = Math.max(0, entry.active - 1);
        this.dispatchPending = true;
      }
      if (this.dispatchPending) {
        this.dispatchPending = false;
        // Drain every idle worker; stop as soon as the queue or fleet is empty.
        for (let granted = 0; granted < 10 && (await this.dispatch()); granted += 1) {
          /* dispatch returns true when it granted a lease */
        }
      }
    } catch {
      /* a failed pass must not stop the hub; the next wake retries */
    } finally {
      this.ticking = false;
    }
    if (this.stopped) return;
    if (this.leases.size > 0 || this.planning?.activeCount || this.design?.activeCount) this.schedule(1000);
    else if (this.dispatchPending) this.schedule(0);
  }

  /**
   * Fail runs that no live worker can still be executing.
   *
   * Leases are in-memory, so a platform restart forgets them while the database
   * still says "leased"/"running" — and the event log, which is what the UI
   * projects, has no terminal event. The result is agents that look busy but are
   * not running. On boot and on disconnect, close those runs out honestly.
   */
  async reconcileOrphanRuns(reason: string): Promise<number> {
    const stale = await this.db.rows<Row>(
      `select r.id, r.workstream_id from runs r
        where r.status in ('leased','running')`,
    );
    for (const run of stale) {
      this.leases.delete(run.id);
      await this.db.rows(`update runs set status='stalled', error=$2, finished_at=now() where id=$1`, [
        run.id,
        reason,
      ]);
      await this.db.rows(`update leases set status='expired' where run_id=$1 and status='active'`, [run.id]);
      await this.store.append(
        run.workstream_id,
        [{ type: "run.stalled", payload: { runId: run.id, reason } }],
        "system",
      );
    }
    if (stale.length > 0) this.store.bus.emit("message", { kind: "runtime" });
    return stale.length;
  }

  private async expireLeases() {
    const now = Date.now();
    for (const [runId, lease] of [...this.leases.entries()]) {
      if (lease.expiresAt > now) continue;
      this.leases.delete(runId);
      const run = await this.db.one<Row>(`select * from runs where id = $1`, [runId]);
      if (!run || run.status === "completed" || run.status === "failed" || run.status === "cancelled") continue;
      await this.db.rows(`update leases set status = 'expired' where id = $1`, [lease.leaseId]);
      await this.db.rows(`update runs set status = 'stalled' where id = $1`, [runId]);
      const entry = this.sockets.get(lease.runtimeId);
      if (entry) entry.active = Math.max(0, entry.active - 1);
      // The worker may be freed now; let this same pass pick up the next run.
      this.dispatchPending = true;
      await this.store.append(run.workstream_id, [{ type: "run.stalled", payload: { runId, reason: "lease expired — worker stopped heartbeating" } }], "system");
      this.store.bus.emit("message", { kind: "runtime" });
    }
  }

  /**
   * Fill every free slot on every open worker.
   *
   * Returns true when at least one run was granted, so the caller can drain in a
   * loop until the queue or the fleet is empty.
   */
  private async dispatch(): Promise<boolean> {
    const open = [...this.sockets.values()].filter(
      (entry) => entry.ws.readyState === WebSocket.OPEN && entry.workspace === true && entry.active < entry.max,
    );
    if (open.length === 0) return false;

    // Resolve each worker's adapters once, not once per candidate run.
    const slots: Array<{ entry: (typeof open)[number]; adapters: string[] }> = [];
    for (const entry of open) {
      const runtime = await this.db.one<Row>(`select capabilities from runtimes where id = $1`, [entry.runtimeId]);
      slots.push({ entry, adapters: (runtime?.capabilities?.adapters as string[]) ?? [] });
    }

    // PM turns use the same advertised runtime slots as engineering work.
    let planningStarted = false;
    for (const { entry, adapters } of slots) {
      if (entry.active >= entry.max || !this.planning) continue;
      const lease = await this.planning.lease(entry.runtimeId, adapters);
      if (lease) { entry.active += 1; this.send(entry.ws, lease); planningStarted = true; }
    }
    for (const { entry, adapters } of slots) {
      if (entry.active >= entry.max || !this.design) continue;
      const lease = await this.design.lease(entry.runtimeId, adapters);
      if (lease) { entry.active += 1; this.send(entry.ws, lease); planningStarted = true; }
    }
    const capacity = slots.reduce((total, slot) => total + (slot.entry.max - slot.entry.active), 0);
    if (capacity <= 0) return planningStarted;

    // One run per workstream: two runs on the same branch would race the
    // fast-forward back into the workstream home, and the later one would review
    // a tree the other is still writing.
    const busyWorkstreams = new Set(
      (await this.db.rows<Row>(`select distinct workstream_id from runs where status in ('leased','running')`)).map(
        (row) => String(row.workstream_id),
      ),
    );

    const candidates = await this.db.rows<Row>(
      `select r.*, w.branch as ws_branch, w.base_branch as ws_base, w.id as ws_id,
              w.project_task_id as ws_project_task_id, t.title as task_title,
              t.objective as task_objective, t.risk as task_risk, t.routing as task_routing
         from runs r
         join workstreams w on w.id = r.workstream_id
         join tasks t on t.id = r.task_id
        where r.status = 'queued'
        order by r.created_at asc
        limit $1`,
      [Math.max(capacity * 4, 20)],
    );

    let started = 0;
    for (const run of candidates) {
      if (started >= capacity) break;
      if (this.inFlight.has(run.id) || this.leases.has(run.id)) continue;
      if (busyWorkstreams.has(String(run.workstream_id))) continue;

      const slot = slots.find(
        (candidate) =>
          candidate.entry.active < candidate.entry.max &&
          (candidate.adapters.length === 0 || candidate.adapters.includes(run.adapter)),
      );
      if (!slot) continue;

      this.inFlight.add(run.id);
      slot.entry.active += 1;
      busyWorkstreams.add(String(run.workstream_id));
      started += 1;

      await this.grant(slot.entry, run).catch(async (err) => {
        slot.entry.active = Math.max(0, slot.entry.active - 1);
        await this.db.rows(`update runs set status = 'failed', error = $2, finished_at = now() where id = $1`, [
          run.id,
          err instanceof Error ? err.message : String(err),
        ]);
        await this.store.append(
          run.workstream_id,
          [{ type: "run.failed", payload: { runId: run.id, error: `lease failed: ${err instanceof Error ? err.message : String(err)}` } }],
          "system",
        );
      });
      this.inFlight.delete(run.id);
    }

    return started > 0 || planningStarted;
  }

  private async grant(worker: { runtimeId: string; ws: WebSocket }, run: Row) {
    const wsId = run.workstream_id;
    const shortRun = run.id.slice(-8);

    // Every run in a workstream works in that workstream's own worktree, on its
    // branch. Harnesses key their sessions by working directory — DSH refuses to
    // resume "a session recorded in <other path>" — so a per-run worktree makes
    // continuation impossible. Runs on one workstream are already serialised, so
    // there is nothing to isolate by directory; the branch remains the unit.
    void shortRun;
    const branch = run.ws_branch;

    let worktreePath: string | null = null;
    let baseSha: string | null = null;
    let repoRow: Row | null = null;
    const project = await this.db.one<Row>(`select * from workstreams where id = $1`, [wsId]);
    if (project?.repo_id) {
      const repo = await this.db.one<Row>(`select * from repos where id = $1`, [project.repo_id]);
      if (repo) {
        repoRow = repo;
        const repoPath = repo.mirror_path;
        baseSha = await this.repos.revParse(repoPath, run.ws_branch);
        worktreePath = this.repos.homePath(wsId);
        // Start each turn from the branch tip, not from whatever a failed or
        // interrupted attempt left in the working copy.
        await this.repos.resetTo(repoPath, worktreePath, run.ws_branch);
        await this.db.rows(`insert into worktrees (id, workstream_id, run_id, path, branch, base_ref) values ($1,$2,$3,$4,$5,$6)`, [
          newId("wt"),
          wsId,
          run.id,
          worktreePath,
          branch,
          baseSha,
        ]);
      }
    }

    // A run-scoped tool token authorises exactly this lease. The image tool is
    // always available — a local repository can still produce a screenshot —
    // while the PR tool is advertised only when there is a real review remote,
    // so the prompt never promises an action the repository cannot support.
    const toolToken = randomUUID();
    let openChangeUrl: string | null = null;
    if (repoRow?.remote_url) {
      const provider = await providerForRemote(repoRow.remote_url, repoRow.provider ?? null);
      if (provider.id !== "local") openChangeUrl = `${this.apiBaseUrl}/api/agent/tools/open-change`;
    }
    const tools: AgentToolAccess = {
      openChangeUrl,
      imageUrl: `${this.apiBaseUrl}/api/agent/tools/attach-image`,
      token: toolToken,
    };

    // Resume only a session this workstream produced with the same adapter: a
    // session from another harness or another branch would be worse than a cold
    // start, because the agent would reason about a conversation that is not
    // this work.
    const resumable = await this.db.one<Row>(
      `select s.harness_session_id as session_id
         from sessions s
         join runs r on r.id = s.run_id
        where r.workstream_id = $1 and r.adapter = $2 and s.resumable = true
        order by s.created_at desc
        limit 1`,
      [wsId, run.adapter],
    );
    const resumeSessionId: string | null = resumable?.session_id ?? null;

    const profile = run.profile_id ? await profilePayload(this.db, run.profile_id) : null;

    // Attachments are part of the work, not UI decoration: the worker needs the
    // bytes to materialise them for the harness.
    const attachmentRows = await this.db.rows<Row>(
      `select id from attachments where task_id = $1 order by created_at asc`,
      [run.task_id],
    );
    const attachments = (await attachmentPayloads(this.db, attachmentRows.map((row) => String(row.id)))).map((attachment) => ({
      id: attachment.id,
      name: attachment.name,
      mimeType: attachment.mimeType,
      size: Number(attachment.size),
      data: attachment.data,
    }));

    // A ticket with an approved design carries a reference to the one pinned
    // artifact, materialised in the worktree the harness already reads. A
    // broken reference throws here, before a lease exists, so the run fails
    // with that message instead of the worker guessing at a draft.
    const task = await buildWorkerKickoffTask(
      this.db,
      run.ws_project_task_id ?? null,
      worktreePath,
      {
        title: run.task_title,
        objective: run.task_objective,
        risk: run.task_risk,
        attachments,
      },
    );

    const epochRow = await this.db.one<Row>(`select coalesce(max(epoch),0)::int as e from leases where run_id = $1`, [run.id]);
    const epoch = Number(epochRow?.e ?? 0) + 1;
    const leaseId = newId("lease");

    this.leases.set(run.id, {
      leaseId,
      runId: run.id,
      runtimeId: worker.runtimeId,
      workstreamId: wsId,
      epoch,
      expiresAt: Date.now() + LEASE_TTL_MS,
    });

    await this.db.rows(
      `insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token) values ($1,$2,$3,$4, now() + interval '30 seconds', $5)`,
      [leaseId, run.id, worker.runtimeId, epoch, toolToken],
    );
    await this.db.rows(
      `update runs set status = 'leased', runtime_id = $2, branch = $3, worktree_path = $4, base_sha = $5, started_at = coalesce(started_at, now()) where id = $1`,
      [run.id, worker.runtimeId, branch, worktreePath, baseSha],
    );

    await this.store.append(
      wsId,
      [{ type: "run.leased", payload: { runId: run.id, runtimeId: worker.runtimeId, epoch, branch, worktree: worktreePath ?? "" } }],
      "system",
    );

    this.send(worker.ws, {
      type: "lease",
      leaseId,
      epoch,
      runId: run.id,
      workstreamId: wsId,
      adapter: run.adapter,
      model: run.model ?? "",
      task,
      tools,
      resumeSessionId,
      chat: leaseChat("workstream", { conflictFix: run.mode === "conflict_fix", tools }),
      // Conflict-resolution runs get one narrow Git exception in their prompt.
      conflictFix: run.mode === "conflict_fix",
      // Config travels with the lease, not the run row: the worker materialises
      // it fresh for every attempt.
      profile: profile
        ? {
            configDirEnv: profile.configDirEnv,
            subdir: profile.subdir,
            files: profile.files,
            settings: profile.settings ?? {},
          }
        : null,
      workspace: {
        path: worktreePath ?? "",
        branch,
        baseRef: run.ws_branch,
        baseBranch: run.ws_base ?? "main",
        repoPath: worktreePath ? this.repos.mirrorPath(project!.repo_id) : "",
      },
    });
  }
}
