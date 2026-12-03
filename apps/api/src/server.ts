import { registerSupervisorRoutes } from "./supervisor-routes";
import { registerVoiceRoutes } from "./voice-routes";
import { VoiceService } from "./domain/voice";
import { SupervisorService } from "./domain/supervisor";
import "./env-bootstrap";
import path from "node:path";
import Fastify from "fastify";
import cors from "@fastify/cors";
import { mirrorLocks, openDb } from "./db";
import { backfillAttachmentBlobs, configureAttachmentStore } from "./domain/attachments";
import { AppUpdater } from "./domain/app-update";
import { ChangeRequestSync } from "./domain/change-sync";
import { CiWatch, ciObserver } from "./domain/ci-observation";
import { RepositoryCi } from "./domain/repository-ci";
import { MACHINE_HEADER, recordUserMachine } from "./domain/user-computer";
import { CommandService } from "./domain/commands";
import { syncConductorWorkspaces } from "./domain/conductor";
import { syncAllIntegrations } from "./domain/integration-sync";
import { migrateLegacyDesignReviews } from "./domain/design-tickets";
import { NoteCaptureService } from "./domain/note-capture";
import { repairPromotedNotes, titleUntitledNotes } from "./domain/project-notes";
import { RepoManager } from "./domain/repo-manager";
import { rebuildAllWorkstreams } from "./domain/projector";
import { reconcileEndedRuns } from "./domain/run-reconcile";
import { baselineRunStatuses, baselineWorkstreamState } from "./domain/state-baseline";
import { EventStore } from "./domain/store";
import { forwardToStream, listenForBridgedMessages, setAgentWaker } from "./domain/stream-bridge";
import { WorkerHub } from "./domain/worker-hub";
import { registerRoutes } from "./routes";
import { renewMcpOAuthTokens } from "./domain/mcp-oauth";
import { ensureSeed } from "./seed";
import { DesignAgentService } from "./domain/design-agent";
import { PLANNING_SURFACES, PlanningService } from "./domain/planning";
import { PmReporter } from "./domain/pm-reports";
import { MemoryService } from "./domain/memory";
import { registerPlanningRoutes } from "./planning-routes";
import { createChatEngine } from "./domain/chat/create-engine";
import type { ChatRef } from "@autopilot/contracts";
import { McpService } from "./domain/mcp";
import { registerMcpRoutes } from "./mcp-routes";
import { registerPluginRoutes } from "./plugins/routes";
import { setCiResponderCommands } from "./domain/ci-responder";
import { pluginHostLink } from "./plugins/hosted";
import { PluginRuntime } from "./plugins/runtime";
import { assertSafeBind, loadAuthConfig, registerAuth } from "./domain/auth";
import { ensureInstallId } from "./domain/install-id";
import { GitHttpBackend } from "./domain/git-http";
import { EnvironmentService } from "./domain/environments";
import { RepositoryEnvironments } from "./domain/environment-repository";
import { registerGitRoutes } from "./git-routes";

// `env-bootstrap` runs before the other imports, so OAuth/provider values from
// the checkout's .env are visible on every launch path; exported variables win.
/**
 * Fail loudly, once.
 *
 * An unhandled rejection used to kill the process with Node's default output,
 * which interleaves with the request log and does not say "the control plane
 * died". Logging the stack here means the crash is visible in the terminal the
 * runner is watching (and it restarts the process).
 */
process.on("unhandledRejection", (reason) => {
  console.error("[api] unhandled promise rejection:", reason instanceof Error ? reason.stack : reason);
});
process.on("uncaughtException", (error) => {
  const message = error instanceof Error ? error.message : String(error);
  console.error("[api] uncaught exception:", error instanceof Error ? error.stack : error);

  // PGlite aborts inside WASM and reports nothing useful. The two causes worth
  // naming are memory pressure and a second process over the same files.
  if (/Aborted\(\)|pglite/i.test(message)) {
    const memory = process.memoryUsage();
    console.error(
      "[api] the embedded database aborted. Common causes: another process using the same data " +
        "directory, or memory pressure (a large database or large attachments).",
    );
    console.error(
      `[api] rss=${Math.round(memory.rss / 1024 / 1024)}MB heapUsed=${Math.round(memory.heapUsed / 1024 / 1024)}MB`,
    );
  }
  process.exit(1);
});

const DATA_DIR = path.resolve(process.env.DATA_DIR ?? ".data");
const PORT = Number(process.env.PORT ?? 3001);
const HOST = process.env.AUTOPILOT_HOST?.trim() || "127.0.0.1";

async function main() {
  // Unconditional stage markers: a WASM abort kills the process before any
  // catch block runs, so the last line printed is the only clue to where it died.
  const stage = (name: string) => console.log(`[api] starting: ${name}`);

  const auth = loadAuthConfig();
  assertSafeBind(HOST, auth);

  stage("open database");
  const db = await openDb();
  const store = new EventStore(db);
  // The Rust server (apps/server) announces its writes through Postgres; this
  // API serves /api/stream, so it publishes them. Only over a Postgres URL:
  // the embedded WebAssembly database has no other writer.
  const databaseUrl = process.env.DATABASE_URL?.trim();
  const bridge = databaseUrl ? listenForBridgedMessages(databaseUrl, store) : null;
  // Set by autopilot-server with AUTOPILOT_STREAM=rust: it serves /api/stream, so this API's messages go to it.
  if (databaseUrl && process.env.AUTOPILOT_STREAM === "rust") store.forwardTo(forwardToStream(db));
  const repos = new RepoManager(DATA_DIR, undefined, databaseUrl ? mirrorLocks(databaseUrl) : null);
  const updates = await AppUpdater.create();
  const commands = new CommandService(db, store, repos, updates);
  const environments = new EnvironmentService(db, { repositories: new RepositoryEnvironments(db) });
  commands.attachEnvironments(environments);
  const noteCaptures = new NoteCaptureService(db, store);
  commands.attachNoteCapture(noteCaptures);
  const changes = new ChangeRequestSync(db, store, {
    onMerged: async (workstreamId, change) => {
      const result = await commands.reconcileMergedChange(workstreamId, "provider-sync", change);
      if (!result.ok) throw new Error(result.error ?? "could not sync the merged change request");
    },
  });
  const apiBaseUrl = process.env.AUTOPILOT_API_URL ?? `http://127.0.0.1:${PORT}`;
  const memory = new MemoryService(db, store);
  const planning = new PlanningService(db, store, commands, DATA_DIR, apiBaseUrl, memory);
  const pmReports = new PmReporter(db, store);
  pmReports.start();
  const design = new DesignAgentService(db, store, DATA_DIR, apiBaseUrl);
  commands.attachDesignExecution(design.execution);
  const supervisor = new SupervisorService(db, store, planning, () => chat, DATA_DIR,
    (turnId,runtimeId) => hub.cancelPlanningRun(turnId,runtimeId));
  const hub = new WorkerHub(db, store, commands, repos, apiBaseUrl, planning, design, memory, supervisor.agent);
  // The Rust server decides about runtimes and the vault (apps/server/src/routes); the hub holds their connections.
  bridge?.onRuntimeControl(
    (message) => hub.onRuntimeControl(message),
    () => hub.onBridgeReconnected(),
  );
  const gitBackend = await GitHttpBackend.create(DATA_DIR, (token, repoId) => hub.authorizeGit(token, repoId));
  if (!gitBackend) console.warn("[api] git http-backend not found; runtimes that cannot see this data directory get no leases");
  hub.configureNodeWorkspace(DATA_DIR);
  hub.configureAccess(auth, await ensureInstallId(DATA_DIR), { gitTransport: gitBackend !== null });
  commands.attachHub(hub);
  const chat = createChatEngine({ db, store, commands, planning, design, runtime: hub, supervisor });
  // A workstream run the Rust server finished hands its chat to the next pending message here.
  bridge?.onTurnEnded((ref, status) => chat.turnEnded(ref as ChatRef, status));

  // A restart forgets the in-memory leases. Rebuild them so the same worker
  // process can adopt its runs, and record the interruption on each run before
  // anything reads the snapshot.
  stage("reconcile in-flight runs");
  const hubLinkToken = process.env.AUTOPILOT_WORKER_HUB_LINK_TOKEN?.trim() || undefined;
  if (hubLinkToken) hub.useServerLeases();
  // With the plugin host too, the Rust server runs design, node, PM, breakout and canvas turns and delivers the planning chats' pending messages.
  if (hubLinkToken && process.env.AUTOPILOT_PLUGIN_HOST === "rust") {
    hub.useServerDesignTurns();
    hub.useServerNodeTurns();
    hub.useServerChatTurns();
    chat.useServerSurfaces(PLANNING_SURFACES);
    setAgentWaker((ref) => planning.threads.wake(ref));
  }
  const recovered = await hub.recover("the platform restarted while this run was in flight");
  if (recovered.workstream) console.log(`[api] marked ${recovered.workstream} in-flight run(s) for recovery after a restart`);
  await db.rows(`update runtimes set status = 'offline'`);
  // A Verify step in flight ended with the process that ran it.
  await hub.checkoutLeases.clear();
  await commands.verifyActivity.clear();

  stage("seed");
  await ensureSeed(db, repos, DATA_DIR);
  // Repository preparation runs in memory; restart what the previous process left unfinished.
  await commands.preparePending();
  // Checkouts of merged or archived workstreams that were never removed.
  void commands
    .releaseFinishedCheckouts()
    .then((released) => released && console.log(`[api] removed the checkouts of ${released} finished workstream(s)`))
    .catch((err) => console.warn(`[api] could not remove finished checkouts: ${err instanceof Error ? err.message : String(err)}`));
  // A chat message sent during a turn waits as pending. Deliver what a restart
  // left behind a completed turn; one behind a failed turn stays held.
  const resumedPending = await chat.resumePending();
  if (resumedPending) console.log(`[api] resumed pending messages in ${resumedPending} chat(s)`);
  // A capture is accepted before routing runs. Resume any row a restart left
  // pending now that projects are available, so no accepted note is stranded.
  const resumedCaptures = await noteCaptures.recover();
  if (resumedCaptures > 0) {
    console.log(`[api] resumed ${resumedCaptures} pending note capture(s)`);
  }
  // "Promoted implies a pointer" is repaired at boot as a defensive fallback;
  // the normal ticket-delete path clears both in one transaction.
  const repairedNotes = await repairPromotedNotes(db);
  if (repairedNotes > 0) {
    console.log(`[api] returned ${repairedNotes} promoted note(s) without a ticket to shaping`);
  }
  // Notes written before titles were generated get theirs, and so do the
  // refinement breakouts named after them.
  const titledNotes = await titleUntitledNotes(db);
  if (titledNotes > 0) console.log(`[api] titled ${titledNotes} untitled note(s)`);
  // v1 project-level design reviews are migrated into feature-scoped design
  // tickets so old records stay readable instead of being stranded off-board.
  const migratedDesigns = await migrateLegacyDesignReviews(db);
  if (migratedDesigns > 0) {
    console.log(`[api] migrated ${migratedDesigns} project-level design review(s) into design tickets`);
  }
  stage("rebuild workstream projections");
  const ended = await reconcileEndedRuns(db, store);
  if (ended > 0) console.log(`[api] recorded the end of ${ended} run(s) whose final event was missing`);
  const baselined = await baselineWorkstreamState(db, store);
  if (baselined > 0) console.log(`[api] recorded the stored state of ${baselined} workstream(s) as their baseline event`);
  const runsBaselined = await baselineRunStatuses(db, store);
  if (runsBaselined > 0) console.log(`[api] recorded the stored status of ${runsBaselined} run(s) their events did not reproduce`);
  const rebuilt = await rebuildAllWorkstreams(db);
  stage("start services");
  if (rebuilt > 0) console.log(`[api] reconciled ${rebuilt} workstream projection(s) from the event log`);
  const caughtUp = await pmReports.catchUp();
  if (caughtUp > 0) console.log(`[api] reported ${caughtUp} worker event(s) to PM conversations`);

  // Imported Conductor projects were previously stored with workspace counts
  // only. Reconcile their open workspaces into workstreams on every boot so an
  // upgrade fixes projects that were imported before this projection existed.
  // The same pass repairs rows written by the first importer, which had no
  // history and a placeholder "queued" state.
  try {
    const synced = await syncConductorWorkspaces(db, async (workstreamId, events) => {
      await store.append(workstreamId, events, "system:conductor");
    });
    if (synced.workstreams > 0 || synced.repaired > 0) {
      console.log(
        `[api] reconciled ${synced.workstreams} new and ${synced.repaired} existing Conductor workspace(s)`,
      );
    }
  } catch (err) {
    console.warn(
      `[api] could not sync Conductor workspaces: ${err instanceof Error ? err.message : String(err)}`,
    );
  }

  // Attachment bytes live outside the database; the store has to know where
  // before the first command writes one.
  configureAttachmentStore(DATA_DIR);

  // Image attachments are sent inline as base64 with the command; the command
  // layer enforces the per-image and total limits.
  // A client always holds an /api/stream connection open; without forcing
  // it closed, close() never resolves and the database is killed mid-write.
  const app = Fastify({ logger: false, bodyLimit: 24 * 1024 * 1024, forceCloseConnections: true });
  // The user's own actions say which computer they are on; agents and workers never do.
  app.addHook("onRequest", async (req) => {
    if (req.method !== "POST" || !req.url.startsWith("/api/") || /^\/api\/(agent|worker|git)\//.test(req.url)) return;
    await recordUserMachine(db, req.headers[MACHINE_HEADER]).catch(() => undefined);
  });
  // With auth on, every legitimate browser client is same-origin; reflecting any origin would only widen exposure.
  await app.register(cors, { origin: auth.apiToken ? false : true, exposedHeaders: ["x-idempotency-key"] });
  registerAuth(app, auth);
  const repositoryCi = new RepositoryCi(db, undefined, ciObserver(db, store));
  const ciWatch = new CiWatch(db, repositoryCi);
  registerRoutes(app, { db, store, commands, repos, changes, hub, environments, repositoryCi });
  registerPlanningRoutes(app, planning, chat);
  registerSupervisorRoutes(app, supervisor, chat);
  registerVoiceRoutes(app, new VoiceService(db, store, supervisor, commands, planning, () => chat, apiBaseUrl));
  if (gitBackend) registerGitRoutes(app, gitBackend);
  // External agents authenticate with a per-client token and act only through
  // the same project/ticket, note and delegation paths exposed to the PM.
  registerMcpRoutes(app, new McpService(db, store, planning, commands));
  setCiResponderCommands(commands);
  // Set by autopilot-server with AUTOPILOT_PLUGIN_HOST=rust: it hosts the plugins and publishes what they provide;
  // this copy keeps the registries for the callers still here, and reloads when the server says it did.
  const rustHostsPlugins = process.env.AUTOPILOT_PLUGIN_HOST === "rust";
  const plugins = new PluginRuntime(db, {
    dataDir: DATA_DIR,
    store,
    runtimes: hub,
    app,
    onReload: () => hub.pushWorkerPlugins(),
    publish: !rustHostsPlugins,
    hosted: rustHostsPlugins ? pluginHostLink() : null,
  });
  if (rustHostsPlugins) bridge?.onPluginsChanged(() => plugins.reload());
  hub.setWorkerPlugins(() => plugins.workerPackages());
  commands.attachPlugins(plugins);
  registerPluginRoutes(app, { db, runtime: plugins, commands, planning });
  // Before listening: a lease built without the plugins' tools would not
  // advertise them, and a client would see every plugin as not running.
  stage("start plugins");
  await plugins.reload();
  await app.listen({ port: PORT, host: HOST });
  // Set by autopilot-server with AUTOPILOT_WORKER_HUB=rust: it holds the workers' sockets and links to this hub.
  hub.attach(app.server, hubLinkToken);

  // Move any attachments still stored as base64 out of the database. Batched and
  // idempotent, so a restart resumes it; startup never waits on it.
  void backfillAttachmentBlobs(db, (message) => console.log(message))
    .then((moved) => {
      if (moved > 0) console.log(`[api] attachment store: ${moved} attachment(s) moved to disk`);
    })
    .catch((error) => console.error("[api] attachment backfill failed:", error));

  // Mergeability is forge state. Poll it after listening so startup is never
  // blocked on a slow provider, and let the broadcast refresh every client.
  changes.start();
  ciWatch.start();

  // Tracker sync is per-project configuration, so it is polled centrally and
  // each enabled connection (Linear or GitHub Issues) is synced independently.
  // The interval is overridable and can be disabled with 0. The legacy Linear
  // variable is still honoured so existing installs keep their cadence.
  const trackerSyncMs = Number(
    process.env.AUTOPILOT_TRACKER_SYNC_MS ?? process.env.AUTOPILOT_LINEAR_SYNC_MS ?? 15_000,
  );
  let trackerSyncTimer: NodeJS.Timeout | null = null;
  const syncTrackers = () => {
    void syncAllIntegrations(db, {
      notify: () => store.publish({ kind: "board" }),
    })
      .then((result) => {
        if (result.errors.length > 0) {
          console.warn(
            `[api] tracker sync reported ${result.errors.length} error(s): ${result.errors[0]}`,
          );
        }
      })
      .catch((err) => {
        console.warn(`[api] tracker sync failed: ${err instanceof Error ? err.message : String(err)}`);
      });
  };
  // With AUTOPILOT_PLUGIN_HOST=rust the server polls (apps/server/src/domain/integration_sync.rs).
  if (!rustHostsPlugins && Number.isFinite(trackerSyncMs) && trackerSyncMs > 0) {
    trackerSyncTimer = setInterval(syncTrackers, trackerSyncMs);
    trackerSyncTimer.unref?.();
  }

  // OAuth MCP servers' tokens are renewed before they expire, so a revoked
  // sign-in shows as needing a new one before a run finds out (mcp-oauth.ts).
  const mcpOAuthTimer = setInterval(() => {
    void renewMcpOAuthTokens(db)
      .then((changed) => {
        if (changed) store.publish({ kind: "projects" });
      })
      .catch((err) => console.warn(`[api] MCP sign-in renewal failed: ${err instanceof Error ? err.message : String(err)}`));
  }, 60_000);
  mcpOAuthTimer.unref?.();

  console.log(`[api] listening on http://${HOST}:${PORT}`);
  console.log(`[api] data dir ${DATA_DIR}`);
  console.log(`[api] auth ${auth.apiToken ? "required (operator token)" : "off (loopback only)"}`);

  let stopping = false;
  const shutdown = async () => {
    if (stopping) return;
    stopping = true;
    changes.stop();
    ciWatch.stop();
    if (trackerSyncTimer) clearInterval(trackerSyncTimer);
    clearInterval(mcpOAuthTimer);
    hub.stop();
    plugins.stop();
    pmReports.stop();
    bridge?.stop();
    try {
      await Promise.race([app.close(),new Promise((resolve) => setTimeout(resolve, 3000))]);
    } catch (err) {
      console.error("[api] closing the HTTP server failed:", err instanceof Error ? err.message : err);
    }
    try {
      await db.close();
    } catch (err) {
      console.error("[api] closing the database failed:", err instanceof Error ? err.message : err);
      process.exit(1);
    }
    process.exit(0);
  };
  process.on("SIGINT", shutdown);
  process.on("SIGTERM", shutdown);

  // Started by autopilot-server (apps/server): stop once it is gone, so a
  // server killed outright leaves no second control plane on the database.
  const serverPid = Number(process.env.AUTOPILOT_SUPERVISOR_PID ?? 0);
  if (Number.isInteger(serverPid) && serverPid > 0) {
    setInterval(() => {
      try {
        process.kill(serverPid, 0);
      } catch {
        console.error(`[api] autopilot-server (pid ${serverPid}) is gone; stopping`);
        void shutdown();
      }
    }, 2000).unref();
  }
}

main().catch((err) => {
  console.error("[api] fatal", err);
  process.exit(1);
});
