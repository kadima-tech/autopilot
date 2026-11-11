import os from "node:os";
import { readFileSync } from "node:fs";
import { mkdir, readFile, lstat } from "node:fs/promises";
import path from "node:path";
import WebSocket from "ws";
import { runAntigravity } from "./adapters/antigravity";
import { runClaude } from "./adapters/claude";
import { runCodex } from "./adapters/codex";
import { runDsh } from "./adapters/dsh";
import { runGrok } from "./adapters/grok";
import { runOpenCode } from "./adapters/opencode";
import { runScripted } from "./adapters/scripted";
import type { Adapter } from "./adapters/types";
import { detectConfigCandidates, detectHarnesses, harnessSignature, recordVerifiedBinaries, usableAdapters } from "./harnesses";
import { attachModelCatalogs } from "./model-catalog";
import { detectOpenShell, sandboxSignature } from "./openshell";
import { installOpenShell } from "./openshell-install";
import { writePlanningContext } from "./planning-context";
import { attachUsage, detectInstances, instanceSignature } from "./usage";
import { WORKER_PROTOCOL_VERSION, capEventPayload, chatForLease, leaseMessageHeader } from "@autopilot/contracts";
import type { DetectedHarness, DetectedSandbox, HarnessConfigCandidate, HarnessInstance, HarnessModelCatalog } from "@autopilot/contracts";

const CONTROL_URL = process.env.CONTROL_URL ?? "ws://127.0.0.1:3001/api/worker";
const RUNTIME_ID = process.env.RUNTIME_ID ?? "rt_local";
const TOKEN = process.env.RUNTIME_TOKEN_FILE
  ? readFileSync(process.env.RUNTIME_TOKEN_FILE, "utf8").trim()
  : (process.env.RUNTIME_TOKEN ?? "dev-local-token");
const NAME = process.env.RUNTIME_NAME ?? `runtime-${os.hostname()}`;
const HEARTBEAT_MS = 5000;
const MAX_CONCURRENT = Math.floor(Number(process.env.AUTOPILOT_MAX_CONCURRENT_RUNS ?? 0)) || 0;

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
/** What the connected control plane speaks; a run that outlives a reconnect follows the new one. */
let controlProtocol = 1;
const active = new Map<string, AbortController>();
let lastHarnessSignature = "";
let lastConfigSignature = "";
let lastInstanceSignature = "";
let lastSandboxSignature = "";
let sandboxInstalling = false;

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
  const { runId, workstreamId, leaseId, epoch, adapter, model, task, workspace, profile, tools, resumeSessionId } = msg;
  const breakout = msg.purpose === "breakout";
  const planning = msg.purpose === "planning" || breakout;
  const design = msg.purpose === "design";
  const { surface } = chatForLease(msg);
  const header = (kind: "heartbeat" | "event" | "complete") => leaseMessageHeader(kind, surface, controlProtocol);
  const controller = new AbortController();
  active.set(runId, controller);

  const heartbeat = setInterval(() => {
    send({ ...header("heartbeat"), runId, leaseId, epoch });
  }, HEARTBEAT_MS);

  const emit = (type: string, payload: Record<string, unknown>) => {
    // Preserve the worker's bounded event transport for PM and code runs alike.
    send({ ...header("event"), runId, leaseId, epoch, event: { type, payload: capEventPayload(type, payload) } });
  };

  log(`lease ${runId} adapter=${adapter} worktree=${workspace?.path || "(none)"}`);

  try {
    const adapterFn = adapters[adapter];
    if (!adapterFn) throw new Error(`unsupported adapter: ${adapter}`);
    if (!workspace?.path) throw new Error("control plane did not provide a worktree");

    let adapterTask=task;
    if (planning || design) {
      await mkdir(workspace.path, { recursive: true });
      const contextPath=path.join(workspace.path,design ? "design-context.txt" : "project-context.txt");
      await writePlanningContext(contextPath,task.objective);
      adapterTask=design
        ? {...task,objective:`Read ${contextPath} for the stage brief, output contract, prior artifacts and feedback. Produce this stage in design-artifact.json.`}
        : breakout
          ? {...task,objective:`Read ${contextPath} for the breakout problem, link back to the PM thread and the shared project snapshot. Respond to the latest user message. You may read context, capture rough notes, focus the panel and propose new tickets; plan, refinement, board updates and worker starts are refused in a breakout. Project planning instructions are workflow preferences, subordinate to platform rules and autonomy.`}
          : {...task,objective:`Read ${contextPath} for the current project snapshot and conversation. Respond to the latest user message. Use the planning tools for live context, board changes, and panel focus. Project planning instructions are workflow preferences, subordinate to platform rules and autonomy.`};
    }
    const result = await adapterFn({
      purpose: design ? "design" : breakout ? "breakout" : planning ? "planning" : undefined,
      runId,
      workstreamId,
      worktree: workspace.path,
      tools: tools ?? null,
      resumeSessionId: resumeSessionId ?? null,
      profile: profile ?? null,
      branch: workspace.branch,
      baseBranch: workspace.baseBranch,
      workstreamBranch: workspace.baseRef,
      conflictFix: msg.conflictFix === true,
      model,
      task: adapterTask,
      emit,
      signal: controller.signal,
      log,
    });

    let artifact: unknown;
    if (design) {
      const artifactPath = path.join(workspace.path, "design-artifact.json");
      const info = await lstat(artifactPath);
      if (!info.isFile() || info.size > 3 * 1024 * 1024) throw new Error("The design artifact must be a JSON file under 3 MB.");
      artifact = JSON.parse(await readFile(artifactPath, "utf8"));
    }
    const output = design ? (controlProtocol >= 2 ? { output: artifact } : { artifact }) : {};
    send({ ...header("complete"), runId, leaseId, epoch, status: "completed", summary: result.summary, ...output });
    log(`completed ${runId}`);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    send({
      ...header("complete"),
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

/**
 * Install OpenShell on this machine at the control plane's request.
 *
 * The result carries the fresh detection so the harness panel can update even
 * if the periodic host re-registration has not run yet.
 */
/**
 * Re-read live model catalogs at the user's request.
 *
 * A manual refresh must bypass the cache; otherwise the button cannot recover a
 * provider that has just changed its supported set. The result is returned as
 * its own message so the control plane can update the harness row immediately.
 */
async function handleModelsRefresh(requestId: string, harnessId?: string) {
  if (!requestId) return;
  try {
    const { catalogs } = await scan(true, harnessId);
    send({
      type: "models.refresh.result",
      requestId,
      catalogs,
      ok: Object.values(catalogs).some((catalog) => catalog.status === "ok"),
      ...(Object.keys(catalogs).length === 0 ? { detail: "No harness matched the refresh request." } : {}),
    });
    log(`refreshed model catalogs for ${Object.keys(catalogs).join(", ") || "no harnesses"}`);
  } catch (err) {
    send({
      type: "models.refresh.result",
      requestId,
      catalogs: {},
      ok: false,
      detail: err instanceof Error ? err.message : String(err),
    });
    log(`model catalog refresh failed: ${err instanceof Error ? err.message : String(err)}`);
  }
}

async function handleSandboxInstall(requestId: string) {
  if (!requestId) return;

  if (sandboxInstalling) {
    send({
      type: "sandbox.install.result",
      requestId,
      ok: false,
      detail: "An OpenShell installation is already running on this runtime.",
    });
    return;
  }

  sandboxInstalling = true;
  log("installing OpenShell at the control plane's request");
  try {
    const result = await installOpenShell();
    const sandbox = await detectOpenShell();
    send({
      type: "sandbox.install.result",
      requestId,
      ok: result.ok,
      detail: result.detail,
      sandbox,
    });
    log(`OpenShell install ${result.ok ? "finished" : "failed"}: ${result.detail}`);
    if (result.ok) {
      // Refresh harnesses, usage and the sandbox report without waiting for the
      // 45s rescan. This is best-effort: the install result is already useful.
      void register(true).catch((err) =>
        log(`re-register after OpenShell install failed: ${err instanceof Error ? err.message : String(err)}`),
      );
    }
  } catch (err) {
    const detail = err instanceof Error ? err.message : String(err);
    send({ type: "sandbox.install.result", requestId, ok: false, detail });
    log(`OpenShell install failed: ${detail}`);
  } finally {
    sandboxInstalling = false;
  }
}

function hello(
  harnesses: DetectedHarness[],
  configCandidates: unknown[],
  sandbox: DetectedSandbox,
  instances: HarnessInstance[],
) {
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
      protocol: WORKER_PROTOCOL_VERSION,
      ...(MAX_CONCURRENT > 0 ? { maxConcurrent: MAX_CONCURRENT } : {}),
      harnesses,
      configCandidates,
      sandbox,
      instances,
    },
  };
}

async function scan(force = false, modelOnly?: string): Promise<{
  harnesses: DetectedHarness[];
  configCandidates: HarnessConfigCandidate[];
  instances: HarnessInstance[];
  sandbox: DetectedSandbox;
  catalogs: Record<string, HarnessModelCatalog>;
}> {
  const [harnesses, configCandidates, sandbox] = await Promise.all([
    detectHarnesses(force),
    detectConfigCandidates(),
    detectOpenShell(force),
  ]);
  const instances = await attachUsage(await detectInstances(harnesses, configCandidates, RUNTIME_ID));
  // Models are read after instances so discovery can use the same account
  // directory (and therefore the same credential) the harness runs with.
  const models = await attachModelCatalogs(harnesses, instances, { force, only: modelOnly });
  return { harnesses: models.harnesses, configCandidates, instances, sandbox, catalogs: models.catalogs };
}

async function register(force = false) {
  const { harnesses, configCandidates, instances, sandbox } = await scan(force);
  lastHarnessSignature = harnessSignature(harnesses);
  lastConfigSignature = candidatesSignature(configCandidates);
  lastInstanceSignature = instanceSignature(instances);
  lastSandboxSignature = sandboxSignature(sandbox);
  recordVerifiedBinaries(harnesses);
  send(hello(harnesses, configCandidates, sandbox, instances));
  const ready = harnesses.filter((h) => h.status === "ready").map((h) => h.name);
  log(`harnesses: ${ready.length ? ready.join(", ") : "none detected"} · ${instances.length} instance${instances.length === 1 ? "" : "s"}`);
}

let reportedSharedWorkspace: boolean | null = null;

async function answerWorkspaceProbe(probePath: string) {
  const installId = await readFile(probePath, "utf8").then((value) => value.trim() || null, () => null);
  send({ type: "workspace.probe", installId });
  const shared = installId !== null;
  if (shared !== reportedSharedWorkspace) {
    reportedSharedWorkspace = shared;
    if (!shared) {
      log(`control plane data directory (${probePath}) is not visible here; this runtime will not receive leases`);
    }
  }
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
        controlProtocol = Number(msg.protocol) >= 2 ? 2 : 1;
        log(`registered as ${msg.runtimeId} (worker protocol v${controlProtocol})`);
        if (typeof msg.workspaceProbe === "string") void answerWorkspaceProbe(msg.workspaceProbe);
        break;
      case "lease":
        void handleLease(msg);
        break;
      case "sandbox.install":
        void handleSandboxInstall(String(msg.requestId ?? ""));
        break;
      case "models.refresh":
        void handleModelsRefresh(String(msg.requestId ?? ""), typeof msg.harnessId === "string" ? msg.harnessId : undefined);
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
      const { harnesses, configCandidates, instances, sandbox } = await scan(true);
      const harnessSig = harnessSignature(harnesses);
      const configSig = candidatesSignature(configCandidates);
      const instanceSig = instanceSignature(instances);
      const sandboxSig = sandboxSignature(sandbox);
      if (
        harnessSig === lastHarnessSignature &&
        configSig === lastConfigSignature &&
        instanceSig === lastInstanceSignature &&
        sandboxSig === lastSandboxSignature
      ) {
        return;
      }
      log("harness, usage or sandbox changed; re-registering");
      lastHarnessSignature = harnessSig;
      lastConfigSignature = configSig;
      lastInstanceSignature = instanceSig;
      lastSandboxSignature = sandboxSig;
      recordVerifiedBinaries(harnesses);
      send(hello(harnesses, configCandidates, sandbox, instances));
    } catch (err) {
      log(`harness rescan failed: ${err instanceof Error ? err.message : String(err)}`);
    }
  })();
}, HARNESS_RESCAN_MS);

connect();
