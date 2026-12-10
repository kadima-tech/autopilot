/** A stand-in worker: connects as the seeded runtime `rt_local`, collects leases and heartbeats them, and never runs anything. */
import { generateKeyPairSync } from "node:crypto";
import { readFileSync } from "node:fs";
import { runtimeFingerprint } from "@autopilot/contracts";
import type { Contract } from "./harness";

/** The seeded runtime's id and token (apps/server/src/domain/seed.rs). */
export const SEEDED_RUNTIME = { id: "rt_local", token: "dev-local-token" } as const;

export interface Lease {
  type: "lease";
  leaseId: string;
  epoch: number;
  runId: string;
  chat?: { surface: string } | null;
  tools?: { token: string } | null;
  broker?: { token: string } | null;
  git?: { token: string; repoId: string; branch: string } | null;
  [key: string]: unknown;
}

export interface StandInWorker {
  /** Its X25519 public key (`x25519:…`), for sealing a vault key to it. */
  publicKey: string;
  fingerprint: string;
  messages: Array<Record<string, any>>;
  leases: Lease[];
  send(message: Record<string, unknown>): void;
  /** Waits until `find` returns something, failing with the API's output after 20 seconds. */
  waitFor<T>(find: () => T | undefined, what: string): Promise<T>;
  lease(match: (lease: Lease) => boolean, what: string): Promise<Lease>;
}

export interface WorkerOptions {
  /** The `capabilities` of the hello: adapters, models, harnesses, protocol… */
  capabilities: Record<string, unknown>;
  /** Approve the runtime through `POST /api/runtimes/{id}/approve` so it may hold credentials (default true). */
  approve?: boolean;
  /** The operator token, when the API was started with one. */
  token?: string;
  /** Default true; when false the workspace probe answers another install's id, so leases come over git with `git.token` (give it `workspaces: ["git"]`). */
  sharesDataDir?: boolean;
}

export async function connectWorker(
  t: { after(fn: () => void | Promise<void>): void },
  api: Contract,
  { capabilities, approve = true, token, sharesDataDir = true }: WorkerOptions,
): Promise<StandInWorker> {
  const { publicKey: key } = generateKeyPairSync("x25519");
  const publicKey = `x25519:${key.export({ format: "jwk" }).x}`;
  const fingerprint = runtimeFingerprint(publicKey)!;
  const messages: Array<Record<string, any>> = [];
  const leases: Lease[] = [];
  const socket = new WebSocket(`${api.api.base.replace(/^http/, "ws")}/api/worker`);
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(String(event.data));
    messages.push(message);
    if (message.type === "lease") leases.push(message);
  });
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve);
    socket.addEventListener("error", reject);
  });
  const heartbeat = setInterval(() => {
    for (const lease of leases) {
      socket.send(JSON.stringify({ type: "heartbeat", surface: lease.chat?.surface ?? "workstream", runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch }));
    }
  }, 3000);
  t.after(() => {
    clearInterval(heartbeat);
    socket.close();
  });

  const waitFor = async <T>(find: () => T | undefined, what: string): Promise<T> => {
    const deadline = Date.now() + 20_000;
    for (;;) {
      const found = find();
      if (found) return found;
      if (Date.now() > deadline) throw new Error(`Timed out waiting for ${what}:\n${api.api.output().slice(-3000)}`);
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  };
  const send = (message: Record<string, unknown>) => socket.send(JSON.stringify(message));
  const hello = () => {
    send({
      type: "hello",
      runtimeId: SEEDED_RUNTIME.id,
      token: SEEDED_RUNTIME.token,
      name: "Contract worker",
      host: "localhost",
      os: "linux",
      arch: "x64",
      publicKey,
      fingerprint,
      capabilities,
    });
  };

  hello();
  const welcome = await waitFor(() => messages.find((message) => message.type === "hello.ok"), "hello.ok");
  if (approve) {
    const approved = await api.call("post", "/api/runtimes/{id}/approve", { params: { id: SEEDED_RUNTIME.id }, token });
    if (approved.status !== 200) throw new Error(`Approving the runtime failed: ${JSON.stringify(approved.body)}`);
    // Say hello again so the control plane sends what an approved runtime gets.
    const seen = messages.length;
    hello();
    await waitFor(() => messages.slice(seen).find((message) => message.type === "hello.ok" && message.approval?.state === "approved"), "the approved hello.ok");
  }
  const probe = [...messages].reverse().find((message) => message.type === "hello.ok")?.workspaceProbe ?? welcome.workspaceProbe;
  if (probe) send({ type: "workspace.probe", installId: sharesDataDir ? readFileSync(probe, "utf8").trim() : "another-install" });

  return {
    publicKey,
    fingerprint,
    messages,
    leases,
    send,
    waitFor,
    lease: (match, what) => waitFor(() => leases.find(match), what),
  };
}
