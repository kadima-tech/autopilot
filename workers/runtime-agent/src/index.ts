import { createSleepGuard } from "./sleep-guard.js";
import { createHash } from "node:crypto";
import os from "node:os";
import path from "node:path";
import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import WebSocket from "ws";
import { runScripted } from "./adapters/scripted";
import { harnessAdapters } from "./harness-modules";
import { loadBuiltinWorkerPlugins, loadInstalledWorkerPlugins } from "./plugins";
import type { Adapter } from "./adapters/types";
import { detectConfigCandidates, detectHarnesses, harnessSignature, recordVerifiedBinaries, usableAdapters } from "./harnesses";
import { attachModelCatalogs } from "./model-catalog";
import { detectOpenShell, sandboxSignature } from "./openshell";
import { installOpenShell } from "./openshell-install";
import { KEEP_WORK, runChatLease, type Lease } from "./chat-runner";
import { execInWorkspace } from "./workspace-exec.js";
import { controlBaseFromUrl, releaseGitWorktrees, type GitTransportConfig } from "./git-workspace";
import { attachUsage, detectInstances, instanceSignature } from "./usage";
import { brokerTokenRequester, forgetProfileUsage, profileUsageSignature, readProfileUsage } from "./profile-usage";
import { loadOrCreateRuntimeIdentity, type RuntimeIdentity } from "./identity";
import { eraseWorkspace, openWorkspace, workspaceEncryptionMode, type OpenWorkspace } from "./workspace-vault";
import { credentialProbeResult, unsealVaultKey } from "./run-credential";
import { WORKER_PROTOCOL_VERSION } from "@autopilot/contracts";
import { computerName, machineId } from "./machine";
import { installHarness } from "./harness-install";
import type {
  BrokerUsageProfile,
  DetectedHarness,
  DetectedSandbox,
  HarnessConfigCandidate,
  HarnessCredentialProbe,
  HarnessInstance,
  HarnessModelCatalog,
  SealedBoxEnvelope,
  WorkerPluginPackage,
} from "@autopilot/contracts";

const CONTROL_URL = process.env.CONTROL_URL ?? "ws://127.0.0.1:3001/api/worker";
const RUNTIME_ID = process.env.RUNTIME_ID ?? "rt_local";
const TOKEN = process.env.RUNTIME_TOKEN_FILE
  ? readFileSync(process.env.RUNTIME_TOKEN_FILE, "utf8").trim()
  : (process.env.RUNTIME_TOKEN ?? "dev-local-token");
/** RUNTIME_NAME, else the computer's own name (resolved in `main`). */
let NAME = process.env.RUNTIME_NAME?.trim() || os.hostname();
/** Groups this worker with the native app on the same computer in Settings. */
let MACHINE_ID: string | null = null;
const HEARTBEAT_MS = 5000;
const MAX_CONCURRENT = Math.floor(Number(process.env.AUTOPILOT_MAX_CONCURRENT_RUNS ?? 0)) || 0;
/** Clones and scratch directories for leases on a control plane whose disk this runtime cannot see. */
const WORKER_DATA_DIR = path.resolve(
  process.env.AUTOPILOT_WORKER_DATA_DIR?.trim() ||
    (process.env.DATA_DIR?.trim()
      ? path.join(process.env.DATA_DIR, "runtimes", RUNTIME_ID)
      : path.join(os.homedir(), ".autopilot", "runtimes", RUNTIME_ID)),
);
/** Never use the control plane's data directory, even when it is visible (a sandboxed or co-located worker). */
const FORCE_GIT = process.env.AUTOPILOT_WORKER_TRANSPORT?.trim() === "git";
const gitTransport: GitTransportConfig ={ dataDir: WORKER_DATA_DIR, controlBase: controlBaseFromUrl(CONTROL_URL) };

// Every harness's adapter comes from its plugin's module, filled in `main`
// once the plugins are loaded; `scripted` is the platform's own test double,
// not a harness.
const adapters: Record<string, Adapter> = { scripted: runScripted };

const HARNESS_RESCAN_MS = 45_000;

let socket: WebSocket | null = null;
/** What the connected control plane speaks; a run that outlives a reconnect follows the new one. */
let controlProtocol = 1;
const active = new Map<string, AbortController>();
/** The workstream of each running lease, by run id; its worktree is not released while it runs. */
const activeWorkstreams = new Map<string, string>();
/** Keeps the machine awake while a run is in flight. */
const sleepGuard = createSleepGuard();
let lastHarnessSignature = "";
let lastConfigSignature = "";
let lastInstanceSignature = "";
let lastSandboxSignature = "";
let sandboxInstalling = false;
/** Loaded once before the first connection; its private half never leaves this process. */
let runtimeIdentity: RuntimeIdentity | null = null;
/** The vault key unwrapped from the last hello.ok, for this connection only. */
let vaultKey: string | null = null;
let vaultError: string | null = null;
/** A lease waits for this so a hello.ok and the first lease cannot race. */
let vaultReady: Promise<void> = Promise.resolve();
/** The configured accounts whose allowance this runtime reads: vault ciphertexts that decrypt here, and broker-held accounts. */
let usageCredentials: HarnessCredentialProbe[] = [];
let usageBrokerProfiles: BrokerUsageProfile[] = [];
let lastProfileUsageSignature = "";

function candidatesSignature(candidates: HarnessConfigCandidate[]): string {
  return candidates.map((c) => `${c.harnessId}:${c.path}:${c.files}`).sort().join("|");
}

function log(msg: string) {
  console.log(`[runtime] ${msg}`);
}

function requireIdentity(): RuntimeIdentity {
  if (!runtimeIdentity) throw new Error("the runtime identity is not loaded");
  return runtimeIdentity;
}

/**
 * Unwrap the sealed vault key and prove which profile credentials this runtime
 * can open.
 *
 * The probe decrypts and discards each plaintext; nothing from this path is
 * retained, logged or sent. Only the ready/unreadable verdict travels back.
 */
async function installVaultKey(msg: {
  vaultKey?: unknown;
  credentials?: unknown;
  brokerProfiles?: unknown;
}): Promise<void> {
  vaultKey = null;
  vaultError = null;
  usageCredentials = [];
  usageBrokerProfiles = brokerProfilesOf(msg.brokerProfiles);
  lastProfileUsageSignature = "";
  if (!msg.vaultKey) return;
  try {
    vaultKey = await unsealVaultKey(msg.vaultKey as SealedBoxEnvelope, requireIdentity());
  } catch (err) {
    vaultError = err instanceof Error ? err.message : String(err);
    log(`vault key unavailable: ${vaultError}`);
    return;
  }
  const probes = Array.isArray(msg.credentials) ? msg.credentials : [];
  if (probes.length === 0) return;
  const profiles: Array<{ profileId: string; ready: boolean; detail?: string | null }> = [];
  for (const probe of probes) {
    if (!probe || typeof probe !== "object") continue;
    const row = probe as { profileId?: unknown };
    if (typeof row.profileId !== "string") continue;
    const result = await credentialProbeResult(vaultKey, probe as HarnessCredentialProbe);
    profiles.push(result);
    if (result.ready) usageCredentials.push(probe as HarnessCredentialProbe);
  }
  if (profiles.length === 0) return;
  send({ type: "credentials.report", profiles });
  const ready = profiles.filter((profile) => profile.ready).length;
  log(`credential readiness: ${ready}/${profiles.length} profile credential${profiles.length === 1 ? "" : "s"} decrypt`);
}

function brokerProfilesOf(value: unknown): BrokerUsageProfile[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((row) =>
    row && typeof row.profileId === "string" && typeof row.harnessId === "string"
      ? [{ profileId: row.profileId, harnessId: row.harnessId }]
      : [],
  );
}

function send(msg: Record<string, unknown>): boolean {
  if (socket?.readyState !== WebSocket.OPEN) return false;
  socket.send(JSON.stringify(msg));
  return true;
}

const brokerTokens = brokerTokenRequester(send);

/**
 * Read each configured account's allowance with its own credential and report
 * it when it changed. Runs after the vault arrives and on every rescan; the
 * usage cache keeps provider calls to one per account per cooldown.
 */
let profileUsageReading = false;

async function reportProfileUsage() {
  if (usageCredentials.length === 0 && usageBrokerProfiles.length === 0) return;
  // One read at a time; the next rescan picks up anything this one missed.
  if (profileUsageReading) return;
  profileUsageReading = true;
  try {
    const profiles = await readProfileUsage({
      vaultKey,
      credentials: usageCredentials,
      brokerProfiles: usageBrokerProfiles,
      brokerToken: (profileId) => brokerTokens.request(profileId),
    });
    const signature = profileUsageSignature(profiles);
    if (profiles.length === 0 || signature === lastProfileUsageSignature) return;
    if (send({ type: "credentials.usage", profiles })) lastProfileUsageSignature = signature;
  } catch (err) {
    log(`account usage read failed: ${err instanceof Error ? err.message : String(err)}`);
  } finally {
    profileUsageReading = false;
  }
}

async function handleLease(lease: Lease) {
  const controller = new AbortController();
  active.set(lease.runId, controller);
  activeWorkstreams.set(lease.runId, lease.workstreamId);
  sleepGuard.update(active.size);
  try {
    await vaultReady;
    await runChatLease(lease, controller, {
      adapters,
      send,
      log,
      protocol: () => controlProtocol,
      heartbeatMs: HEARTBEAT_MS,
      git: gitTransport,
      vaultKey: () => vaultKey,
      vaultError: () => vaultError,
      controlBase: controlBaseFromUrl(CONTROL_URL),
      runtimeSecretKey: () => runtimeIdentity?.secretKey ?? null,
    });
  } finally {
    active.delete(lease.runId);
    activeWorkstreams.delete(lease.runId);
    sleepGuard.update(active.size);
  }
}

/** Remove the worktrees of archived workstreams, except where a lease is still running. */
async function handleWorkspacesRelease(workstreamIds: string[]) {
  const ids = workstreamIds.filter((id): id is string => typeof id === "string" && id.length > 0);
  if (ids.length === 0) return;
  try {
    const released = await releaseGitWorktrees(gitTransport, ids, new Set(activeWorkstreams.values()));
    if (released.length > 0) log(`removed the worktrees of ${released.length} archived workstream(s)`);
  } catch (err) {
    log(`could not remove archived worktrees: ${err instanceof Error ? err.message : String(err)}`);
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

const harnessInstalls = new Set<string>();

/**
 * Install a harness CLI at the control plane's request (Settings → Computers),
 * then rescan and re-register before answering, so the computer card already
 * lists the harness when the result arrives.
 */
async function handleHarnessInstall(requestId: string, harnessId: string) {
  if (!requestId) return;
  if (harnessInstalls.has(harnessId)) {
    send({ type: "harness.install.result", requestId, ok: false, detail: `${harnessId} is already being installed here.` });
    return;
  }
  harnessInstalls.add(harnessId);
  log(`installing harness ${harnessId} at the control plane's request`);
  try {
    const result = await installHarness(harnessId);
    if (result.ok) {
      await register(true).catch((err) =>
        log(`re-register after installing ${harnessId} failed: ${err instanceof Error ? err.message : String(err)}`),
      );
    }
    log(`harness install ${harnessId}: ${result.detail}`);
    send({ type: "harness.install.result", requestId, ok: result.ok, detail: result.detail });
  } finally {
    harnessInstalls.delete(harnessId);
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
    ...(MACHINE_ID ? { machineId: MACHINE_ID } : {}),
    publicKey: requireIdentity().publicKey,
    fingerprint: requireIdentity().fingerprint,
    capabilities: {
      adapters: advertised,
      models: ["scripted/deterministic", process.env.OPENCODE_MODEL ?? "opencode/big-pickle"],
      cwdWorktrees: true,
      protocol: WORKER_PROTOCOL_VERSION,
      supervisorChat: true,
      voiceChat: true,
      workspaces: ["shared", "git"],
      forgeWorkspace: true,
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
  const installId = FORCE_GIT ? null : await readFile(probePath, "utf8").then((value) => value.trim() || null, () => null);
  send({ type: "workspace.probe", installId });
  const shared = installId !== null;
  if (shared !== reportedSharedWorkspace) {
    reportedSharedWorkspace = shared;
    if (!shared) {
      log(
        FORCE_GIT
          ? `AUTOPILOT_WORKER_TRANSPORT=git: leases will run over git in ${WORKER_DATA_DIR}`
          : `control plane data directory (${probePath}) is not visible here; leases will run over git in ${WORKER_DATA_DIR}`,
      );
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
        if (msg.approval) {
          const fingerprint = msg.approval.fingerprint ?? requireIdentity().fingerprint;
          if (msg.approval.state === "pending") {
            log(
              `approval pending for fingerprint ${fingerprint}${msg.approval.keyChanged ? " (key changed)" : ""}; approve this runtime in the Autopilot app — it receives no leases until then`,
            );
          } else if (msg.approval.state === "approved") {
            log(`approved (fingerprint ${fingerprint})`);
          } else if (msg.approval.state === "rejected") {
            log(`the control plane refused this runtime's key (fingerprint ${fingerprint})`);
            void revokeWorkspace();
          } else {
            log(`approval state: ${msg.approval.state} (fingerprint ${fingerprint})`);
          }
        }
        if (typeof msg.workspaceProbe === "string") void answerWorkspaceProbe(msg.workspaceProbe);
        // Unwrap and probe before a lease can arrive; handleLease awaits this.
        vaultReady = installVaultKey(msg).catch((err) => {
          vaultKey = null;
          vaultError = err instanceof Error ? err.message : String(err);
          log(`vault key setup failed: ${vaultError}`);
        });
        void vaultReady.then(reportProfileUsage);
        break;
      case "vault.update":
        // The vault or a credential changed while this runtime was connected.
        // Replace the key before the next lease; a lease already in flight
        // keeps the credential it decrypted for its own run. An account's
        // allowance is read again, since its credential may be a new one.
        forgetProfileUsage([...usageCredentials, ...usageBrokerProfiles].map((entry) => entry.profileId));
        vaultReady = installVaultKey(msg).catch((err) => {
          vaultKey = null;
          vaultError = err instanceof Error ? err.message : String(err);
          log(`vault key update failed: ${vaultError}`);
        });
        void vaultReady.then(reportProfileUsage);
        break;
      case "broker.token.result":
        brokerTokens.answer(msg);
        break;
      case "plugins.update":
        void handlePlugins(Array.isArray(msg.plugins) ? msg.plugins : []);
        break;
      case "lease":
        void handleLease(msg);
        break;
      case "sandbox.install":
        void handleSandboxInstall(String(msg.requestId ?? ""));
        break;
      case "harness.install":
        void handleHarnessInstall(String(msg.requestId ?? ""), String(msg.harnessId ?? ""));
        break;
      case "models.refresh":
        void handleModelsRefresh(String(msg.requestId ?? ""), typeof msg.harnessId === "string" ? msg.harnessId : undefined);
        break;
      case "workspace.exec":
        void execInWorkspace(
          {
            workstreamId: String(msg.workstreamId ?? ""),
            action: String(msg.action ?? ""),
            command: String(msg.command ?? ""),
            detached: msg.detached === true,
            ...(typeof msg.workspace === "string" ? { workspace: msg.workspace } : {}),
            ...(typeof msg.route === "string" ? { route: msg.route } : {}),
          },
          gitTransport,
        ).then((result) => send({ type: "workspace.exec.result", requestId: String(msg.requestId ?? ""), ...result }));
        break;
      case "workspaces.release":
        void handleWorkspacesRelease(Array.isArray(msg.workstreamIds) ? msg.workstreamIds : []);
        break;
      case "cancel": {
        const controller = active.get(msg.runId);
        if (controller) {
          log(`cancel requested for ${msg.runId}`);
          controller.abort(msg.keepWork === true ? KEEP_WORK : undefined);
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

function shutdown() {
  for (const controller of active.values()) controller.abort();
  sleepGuard.stop();
  socket?.close();
  void (workspace?.close() ?? Promise.resolve()).catch(() => undefined).finally(() => process.exit(0));
}
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);

// Re-probe periodically so a harness installed while the runtime is up joins
// the pool without a restart. Re-register only when something changed.
setInterval(() => {
  void (async () => {
    if (!socket || socket.readyState !== WebSocket.OPEN) return;
    void reportProfileUsage();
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

/** The adapters this worker can run: the platform's own test double and one per harness in effect. */
function refreshAdapters(): void {
  for (const id of Object.keys(adapters)) delete adapters[id];
  Object.assign(adapters, { scripted: runScripted }, harnessAdapters());
}

let pluginsLoading: Promise<void> = Promise.resolve();
const pluginsSignature = (plugins: WorkerPluginPackage[]) => createHash("sha256").update(JSON.stringify(plugins)).digest("hex");
let loadedPlugins = pluginsSignature([]);

/**
 * The control plane sent the installed plugins this runtime may load; apply
 * them one update at a time. The same set again is ignored: it arrives after
 * every hello, and applying it re-registers, which sends another hello.
 */
function handlePlugins(plugins: WorkerPluginPackage[]): Promise<void> {
  const apply = async () => {
    const signature = pluginsSignature(plugins);
    if (signature === loadedPlugins) return;
    loadedPlugins = signature;
    await loadInstalledWorkerPlugins(WORKER_DATA_DIR, plugins, log);
    refreshAdapters();
    await register(true);
  };
  pluginsLoading = pluginsLoading.then(apply, apply).catch((err) => {
    log(`plugin update failed: ${err instanceof Error ? err.message : String(err)}`);
  });
  return pluginsLoading;
}

let workspace: OpenWorkspace | null = null;

/** A refused (revoked) device loses its checkouts: the encrypted workspace is unmounted and deleted. */
async function revokeWorkspace() {
  if (!workspace?.encrypted) return;
  workspace = null;
  try {
    await eraseWorkspace(WORKER_DATA_DIR);
    log("this runtime was revoked: its encrypted workspace was deleted");
  } catch (err) {
    log(`could not delete the encrypted workspace: ${err instanceof Error ? err.message : String(err)}`);
  }
}

async function main() {
  try {
    await loadBuiltinWorkerPlugins();
    refreshAdapters();
  } catch (err) {
    log(`could not load the harness plugins: ${err instanceof Error ? err.message : String(err)}`);
    process.exitCode = 1;
    return;
  }
  try {
    runtimeIdentity = await loadOrCreateRuntimeIdentity(RUNTIME_ID);
    log(`identity fingerprint ${runtimeIdentity.fingerprint}`);
    log(`private key stored in ${runtimeIdentity.store}; only the public key and fingerprint leave this machine`);
  } catch (err) {
    log(`could not load the runtime identity: ${err instanceof Error ? err.message : String(err)}`);
    process.exitCode = 1;
    return;
  }
  try {
    workspace = await openWorkspace({
      dataDir: WORKER_DATA_DIR,
      secretKey: runtimeIdentity.secretKey,
      mode: workspaceEncryptionMode(),
      log,
    });
    gitTransport.dataDir = workspace.root;
  } catch (err) {
    log(`could not open the workspace: ${err instanceof Error ? err.message : String(err)}`);
    process.exitCode = 1;
    return;
  }
  MACHINE_ID = await machineId();
  if (!process.env.RUNTIME_NAME?.trim()) NAME = await computerName();
  connect();
}

void main();
