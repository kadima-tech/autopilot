import type { IncomingMessage, Server } from "node:http";
import { WebSocket, WebSocketServer } from "ws";
import type { WorkerPluginPackage } from "@autopilot/contracts";
import { safeEqual } from "./auth";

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
  /** The server expired a workstream lease this runtime held. */
  released(runtimeId: string, workstreamId: string): void;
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

  config(input: { workspaceProbe: string | null; heartbeatMs: number }) {
    this.frame({ type: "config", ...input });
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
      let frame: { type?: string; conn?: number; approved?: boolean; text?: string; runtimeId?: string; workstreamId?: string };
      try {
        frame = JSON.parse(String(raw));
      } catch {
        return;
      }
      const conn = Number(frame.conn);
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
