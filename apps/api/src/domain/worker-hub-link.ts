import type { IncomingMessage, Server } from "node:http";
import { WebSocket, WebSocketServer } from "ws";
import type { WorkerPluginPackage, WorkspaceTransport } from "@autopilot/contracts";
import { safeEqual } from "./auth";
import { forgeGitEnv } from "./providers";

/**
 * The link from the Rust server's worker hub (`apps/server/src/domain/worker_hub.rs`,
 * `AUTOPILOT_WORKER_HUB=rust`). The server holds the workers' sockets and
 * answers their hellos; this side keeps the runs and reaches each worker
 * through a `LinkSocket`. See "The worker hub" in `docs/server.md`.
 */
export const WORKER_HUB_LINK_PATH = "/api/internal/worker-hub";
export const WORKER_HUB_LINK_HEADER = "x-autopilot-hub-link";

/** What the hub needs of a worker's socket: a `ws` socket, or one the Rust server holds. */
export interface WorkerSocket {
  readonly readyState: number;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

/** One worker connection the Rust server holds, addressed by its connection id. */
export class LinkSocket implements WorkerSocket {
  readyState: number = WebSocket.OPEN;
  runtimeId: string | null = null;
  /** Settles once the hub holds this connection; its later frames wait for it. */
  registered: Promise<void> = Promise.resolve();

  constructor(
    private readonly link: HubLink,
    readonly conn: number,
  ) {}

  send(data: string) {
    if (this.readyState === WebSocket.OPEN) this.link.frame({ type: "send", conn: this.conn, text: data });
  }

  close(code?: number, reason?: string) {
    if (this.readyState !== WebSocket.OPEN) return;
    this.readyState = WebSocket.CLOSING;
    this.link.frame({ type: "close", conn: this.conn, code: code ?? 1000, reason: reason ?? "" });
  }
}

export interface HubLinkEvents {
  /** The link opened; send what the server needs before it admits a hello. */
  opened(): void;
  /** The server sent `hello.ok` to this connection; `hello` is the worker's frame as it arrived. */
  connected(socket: LinkSocket, approved: boolean, hello: string): void;
  message(socket: LinkSocket, text: string): void;
  approval(socket: LinkSocket, approved: boolean): void;
  closed(socket: LinkSocket): void;
  /** The server ended a lease this runtime held: a workstream's that expired, or a node turn's (no workstream). */
  released(runtimeId: string, workstreamId: string): void;
  /** What the server's dispatcher needs of this hub for each connection it holds. */
  dispatchState(): Promise<DispatchState[]>;
  /** The server's dispatcher chose this runtime and source (for a workstream, the run): the lease frame to send, or null. */
  grant(request: GrantRequest): Promise<Record<string, unknown> | null>;
  /** The server granted a workstream run's lease itself (`AUTOPILOT_PLUGIN_HOST=rust`): count the slot. */
  leased(runtimeId: string, workstreamId: string): void;
  /** The server took a workstream run's events and fenced its completion: finish it here (`completeRun`). */
  completeRun(request: LinkedCompletion): Promise<void>;
  /** A `mirror` run waits for its repository: prepare it (`prepareWorkstream`). */
  prepareWorkstream(workstreamId: string): void;
  /** Work the server's board start asks of a service still here (`LinkedCall`). */
  call(method: string, params: Record<string, unknown>): Promise<unknown>;
}

export interface LinkedCompletion {
  runtimeId: string;
  workstreamId: string;
  runId: string;
  status: "completed" | "failed" | "cancelled";
  summary: string;
  error?: string | null;
  usage?: Record<string, unknown> | null;
  report: Record<string, unknown>;
}

export interface DispatchState {
  runtimeId: string;
  conn: number;
  mode: WorkspaceTransport | "none" | null;
  /** Planning, design, node and supervisor turns leased to it; workstream leases are rows the server counts itself. */
  turns: number;
}

export interface GrantRequest {
  conn: number;
  runtimeId: string;
  source: string;
  runId?: string;
  /** The queued node turn the server chose (`node_turns`), with the plugin host and the hub both Rust. */
  turnId?: string;
  adapters: string[];
  transport: WorkspaceTransport;
  forgeWorkspace: boolean;
  fleet: { forge: boolean; mirror: boolean };
  incarnation?: string;
}

/** Accepts the Rust server's link on the API's own port and turns its frames into worker events. */
export class HubLink {
  private wss: WebSocketServer;
  private ws: WebSocket | null = null;
  private sockets = new Map<number, LinkSocket>();

  constructor(server: Server, token: string, private readonly events: HubLinkEvents) {
    this.wss = new WebSocketServer({
      server,
      path: WORKER_HUB_LINK_PATH,
      verifyClient: ({ req }: { req: IncomingMessage }) => safeEqual(String(req.headers[WORKER_HUB_LINK_HEADER] ?? ""), token),
    });
    this.wss.on("connection", (ws) => this.onLink(ws));
  }

  frame(message: Record<string, unknown>) {
    if (this.ws?.readyState === WebSocket.OPEN) this.ws.send(JSON.stringify(message));
  }

  config(input: { workspaceProbe: string | null; heartbeatMs: number; sources: string[] }) {
    this.frame({ type: "config", ...input });
  }

  /** Ask the server's dispatcher for a pass. */
  wake() {
    this.frame({ type: "wake" });
  }

  private answer(type: string, id: unknown, work: () => Promise<Record<string, unknown>>) {
    work().then(
      (result) => this.frame({ type, id, ...result }),
      (err) => this.frame({ type, id, error: err instanceof Error ? err.message : String(err) }),
    );
  }

  plugins(plugins: WorkerPluginPackage[]) {
    this.frame({ type: "plugins", plugins });
  }

  pushVault() {
    this.frame({ type: "push-vault" });
  }

  close() {
    this.ws?.close();
    this.wss.close();
  }

  private onLink(ws: WebSocket) {
    // A reconnecting server replaces the previous link; its workers were closed with it.
    this.ws?.terminate();
    this.dropSockets();
    this.ws = ws;
    ws.on("message", (raw: Buffer) => {
      let frame: {
        type?: string;
        id?: unknown;
        conn?: number;
        approved?: boolean;
        text?: string;
        runtimeId?: string;
        workstreamId?: string;
        remoteUrl?: string | null;
      };
      try {
        frame = JSON.parse(String(raw));
      } catch {
        return;
      }
      const conn = Number(frame.conn);
      if (frame.type === "dispatch-state") {
        this.answer(frame.type, frame.id, async () => ({ runtimes: await this.events.dispatchState() }));
        return;
      }
      if (frame.type === "grant") {
        this.answer(frame.type, frame.id, async () => ({ lease: await this.events.grant(frame as unknown as GrantRequest) }));
        return;
      }
      if (frame.type === "git-env") {
        this.answer(frame.type, frame.id, async () => ({ env: await forgeGitEnv(frame.remoteUrl ?? null) }));
        return;
      }
      if (frame.type === "complete-run") {
        this.answer(frame.type, frame.id, async () => {
          await this.events.completeRun(frame as unknown as LinkedCompletion);
          return {};
        });
        return;
      }
      if (frame.type === "call") {
        const call = frame as { method?: unknown; params?: unknown };
        this.answer(frame.type, frame.id, async () => ({
          result: (await this.events.call(String(call.method ?? ""), (call.params ?? {}) as Record<string, unknown>)) ?? null,
        }));
        return;
      }
      if (frame.type === "leased") {
        this.events.leased(String(frame.runtimeId ?? ""), String(frame.workstreamId ?? ""));
        return;
      }
      if (frame.type === "prepare-workstream") {
        this.events.prepareWorkstream(String(frame.workstreamId ?? ""));
        return;
      }
      if (frame.type === "released") {
        this.events.released(String(frame.runtimeId ?? ""), String(frame.workstreamId ?? ""));
        return;
      }
      if (frame.type === "connected") {
        let socket = this.sockets.get(conn);
        if (!socket) {
          socket = new LinkSocket(this, conn);
          this.sockets.set(conn, socket);
        }
        this.events.connected(socket, frame.approved === true, String(frame.text ?? ""));
        return;
      }
      const socket = this.sockets.get(conn);
      if (!socket) return;
      if (frame.type === "message") this.events.message(socket, String(frame.text ?? ""));
      else if (frame.type === "approval") this.events.approval(socket, frame.approved === true);
      else if (frame.type === "closed") {
        this.sockets.delete(conn);
        socket.readyState = WebSocket.CLOSED;
        this.events.closed(socket);
      }
    });
    ws.on("close", () => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.dropSockets();
    });
    this.events.opened();
  }

  private dropSockets() {
    const sockets = [...this.sockets.values()];
    this.sockets.clear();
    for (const socket of sockets) {
      socket.readyState = WebSocket.CLOSED;
      this.events.closed(socket);
    }
  }
}
