import os from "node:os";
import WebSocket from "ws";
import { prepareAttachments } from "./attachments";
import { runAntigravity } from "./adapters/antigravity";
import { runClaude } from "./adapters/claude";
import { runCodex } from "./adapters/codex";
import { runDsh } from "./adapters/dsh";
import { runGrok } from "./adapters/grok";
import { runOpenCode } from "./adapters/opencode";
import { runScripted } from "./adapters/scripted";
import type { Adapter } from "./adapters/types";
import { detectConfigCandidates, detectHarnesses, harnessSignature, recordVerifiedBinaries, usableAdapters } from "./harnesses";
import { detectOpenShell, sandboxSignature } from "./openshell";
import type { DetectedHarness, DetectedSandbox, HarnessConfigCandidate } from "@autopilot/contracts";

const CONTROL_URL = process.env.CONTROL_URL ?? "ws://127.0.0.1:3001/api/worker";
const RUNTIME_ID = process.env.RUNTIME_ID ?? "rt_local";
const TOKEN = process.env.RUNTIME_TOKEN ?? "dev-local-token";
const NAME = process.env.RUNTIME_NAME ?? `runtime-${os.hostname()}`;
const HEARTBEAT_MS = 5000;

const adapters: Record<string, Adapter> = {
  scripted: runScripted,
  opencode: runOpenCode,
  claude: runClaude,
  codex: runCodex,
  antigravity: runAntigravity,
  grok: runGrok,
  dsh: runDsh,
};

const HARNESS_RESCAN_MS = 45_000;

let socket: WebSocket | null = null;
const active = new Map<string, AbortController>();
let lastHarnessSignature = "";
let lastConfigSignature = "";
let lastSandboxSignature = "";

function candidatesSignature(candidates: HarnessConfigCandidate[]): string {
  return candidates.map((c) => `${c.harnessId}:${c.path}:${c.files}`).sort().join("|");
}

function log(msg: string) {
  console.log(`[runtime] ${msg}`);
}

function send(msg: Record<string, unknown>) {
  if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(msg));
}

async function handleLease(msg: any) {
  const { runId, leaseId, epoch, adapter, model, workspace, profile, tools } = msg;
  // Attachments are materialised into the worktree before the harness starts,
  // so the task's objective and attachment paths are rewritten below.
  let task = msg.task;
  const controller = new AbortController();
  active.set(runId, controller);

  const heartbeat = setInterval(() => {
    send({ type: "heartbeat", runId, leaseId, epoch });
  }, HEARTBEAT_MS);

  const emit = (type: string, payload: Record<string, unknown>) => {
    send({ type: "event", runId, leaseId, epoch, event: { type, payload } });
  };

  log(`lease ${runId} adapter=${adapter} worktree=${workspace?.path || "(none)"}`);

  try {
    const adapterFn = adapters[adapter];
    if (!adapterFn) throw new Error(`unsupported adapter: ${adapter}`);
    if (!workspace?.path) throw new Error("control plane did not provide a worktree");

    if (Array.isArray(task?.attachments) && task.attachments.length > 0) {
      const prepared = await prepareAttachments(workspace.path, task.attachments);
      const paths = new Map<string, string>(
        prepared.files.map((file) => [file.id, file.path] as [string, string]),
      );
      task = {
        ...task,
        objective: [task.objective, prepared.objective].filter(Boolean).join("\n\n"),
        attachments: task.attachments.map((attachment: any) => ({
          ...attachment,
          path: paths.get(attachment.id),
        })),
      };
      emit("run.progress", {
        message: `Prepared ${prepared.files.length} attached image${prepared.files.length === 1 ? "" : "s"}`,
      });
      log(`materialised ${prepared.files.length} attachment(s) for ${runId}`);
    }

    const result = await adapterFn({
      runId,
      worktree: workspace.path,
      tools: tools ?? null,
      profile: profile ?? null,
      branch: workspace.branch,
      baseBranch: workspace.baseBranch,
      workstreamBranch: workspace.baseRef,
      model,
      task,
      emit,
      signal: controller.signal,
      log,
    });

    send({ type: "complete", runId, leaseId, epoch, status: "completed", summary: result.summary });
    log(`completed ${runId}`);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    send({
      type: "complete",
      runId,
      leaseId,
      epoch,
      status: controller.signal.aborted ? "cancelled" : "failed",
      error: message,
    });
    log(`failed ${runId}: ${message}`);
  } finally {
    clearInterval(heartbeat);
    active.delete(runId);
  }
}

function hello(harnesses: DetectedHarness[], configCandidates: unknown[], sandbox: DetectedSandbox) {
  const usable = usableAdapters(harnesses);
  // `scripted` is always available: it is the platform's own smoke-test double,
  // not an external harness.
  const advertised = Array.from(new Set(["scripted", ...usable.filter((a) => a in adapters)]));
  return {
    type: "hello",
    runtimeId: RUNTIME_ID,
    token: TOKEN,
    name: NAME,
    host: os.hostname(),
    os: process.platform,
    arch: process.arch,
    capabilities: {
      adapters: advertised,
      models: ["scripted/deterministic", process.env.OPENCODE_MODEL ?? "opencode/big-pickle"],
      cwdWorktrees: true,
      // How many runs this runtime will execute at once. The control plane fills
      // every free slot instead of keeping a single in-flight run per worker.
      maxConcurrent: Number(process.env.AUTOPILOT_MAX_CONCURRENT_RUNS ?? 4) || 4,
      harnesses,
      configCandidates,
      sandbox,
    },
  };
}

async function register(force = false) {
  const [harnesses, configCandidates, sandbox] = await Promise.all([
    detectHarnesses(force),
    detectConfigCandidates(),
    detectOpenShell(force),
  ]);
  lastHarnessSignature = harnessSignature(harnesses);
  lastConfigSignature = candidatesSignature(configCandidates);
  lastSandboxSignature = sandboxSignature(sandbox);
  recordVerifiedBinaries(harnesses);
  send(hello(harnesses, configCandidates, sandbox));
  const ready = harnesses.filter((h) => h.status === "ready").map((h) => h.name);
  log(`harnesses: ${ready.length ? ready.join(", ") : "none detected"}`);
  const sandboxLabel =
    sandbox.status === "ready" ? `OpenShell ${sandbox.version ?? ""}`.trim() : `OpenShell ${sandbox.status}`;
  log(`sandbox: ${sandboxLabel}`);
}

function connect() {
  log(`connecting to ${CONTROL_URL}`);
  const ws = new WebSocket(CONTROL_URL);
  socket = ws;

  ws.on("open", () => {
    log("connected");
    void register();
  });

  ws.on("message", (raw) => {
    let msg: any;
    try {
      msg = JSON.parse(String(raw));
    } catch {
      return;
    }
    switch (msg.type) {
      case "hello.ok":
        log(`registered as ${msg.runtimeId}`);
        break;
      case "lease":
        void handleLease(msg);
        break;
      case "cancel": {
        const controller = active.get(msg.runId);
        if (controller) {
          log(`cancel requested for ${msg.runId}`);
          controller.abort();
        }
        break;
      }
      case "error": {
        log(`control plane error: ${msg.message}`);
        const stale = /stale lease epoch for run (\S+)/.exec(String(msg.message));
        if (stale) {
          const controller = active.get(stale[1]);
          if (controller) {
            log(`abandoning ${stale[1]}: another lease owns this run now`);
            controller.abort();
          }
        }
        break;
      }
    }
  });

  ws.on("close", () => {
    log("disconnected, retrying in 2s");
    socket = null;
    setTimeout(connect, 2000);
  });

  ws.on("error", (err) => log(`socket error: ${err.message}`));
}

process.on("SIGINT", () => {
  for (const controller of active.values()) controller.abort();
  socket?.close();
  process.exit(0);
});

// Re-probe periodically so a harness installed while the runtime is up joins
// the pool without a restart. Re-register only when something changed.
setInterval(() => {
  void (async () => {
    if (!socket || socket.readyState !== WebSocket.OPEN) return;
    try {
      const [harnesses, configCandidates, sandbox] = await Promise.all([
        detectHarnesses(true),
        detectConfigCandidates(),
        detectOpenShell(true),
      ]);
      const harnessSig = harnessSignature(harnesses);
      const configSig = candidatesSignature(configCandidates);
      const sandboxSig = sandboxSignature(sandbox);
      if (harnessSig === lastHarnessSignature && configSig === lastConfigSignature && sandboxSig === lastSandboxSignature) {
        return;
      }
      log("harness/sandbox set changed; re-registering");
      lastHarnessSignature = harnessSig;
      lastConfigSignature = configSig;
      lastSandboxSignature = sandboxSig;
      recordVerifiedBinaries(harnesses);
      send(hello(harnesses, configCandidates, sandbox));
    } catch (err) {
      log(`harness rescan failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  })();
}, HARNESS_RESCAN_MS);

connect();
