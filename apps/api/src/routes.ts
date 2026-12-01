import { existsSync } from "node:fs";
import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { MAX_AGENTS_PER_COMPUTER, PROJECT_NOTE_STATUSES, changeRequestNumber, parseCommand } from "@autopilot/contracts";
import { REPRODUCTION_HOWS } from "@autopilot/contracts/discovery";
import type { Db } from "./db";
import { toIso } from "./db";
import { countActiveRuns, type AppUpdater } from "./domain/app-update";
import { appSettingsView, loadAppSettings, resolveUpdateAction } from "./domain/app-settings";
import type { ChangeRequestSync } from "./domain/change-sync";
import type { CommandService } from "./domain/commands";
import type { EnvironmentService } from "./domain/environments";
import { readAttachment } from "./domain/attachments";
import { loadConductorImportStatus } from "./domain/conductor";
import {
  listDesignReviewSummaries,
  loadDesignCapabilities,
  loadDesignReviewView,
} from "./domain/design-review";
import { listProjectNoteViews } from "./domain/project-notes";
import { MAX_REFERENCE_IDS, parseReferenceIds, resolveReferences } from "./domain/references";
import { loadUsageReport } from "./domain/usage";
import { getProjectNoteViewWithTransfers } from "./domain/note-transfer";
import { getProjectTaskView, listProjectTaskViews } from "./domain/project-tasks";
import { workstreamTaskSnapshot } from "./domain/run-task-snapshot";
import type { NoteCaptureService } from "./domain/note-capture";
import type { WorkerHub } from "./domain/worker-hub";
import { approveRuntime, rejectRuntime, removeRuntime, setRuntimeLimit } from "./domain/runtime-identity";
import { getVault } from "./domain/harness-credentials";
import { completeSetupStep, revokeAccess, storeAccessCredential } from "./domain/access-grants";
import { listProjectMcps } from "./domain/project-mcps";
import { MCP_OAUTH_CALLBACK_PATH, callbackPage, finishMcpOAuth } from "./domain/mcp-oauth";
import { listGrants } from "./domain/access-grant-store";
import { listAccessInventory } from "./domain/access-inventory";
import { getVaultRotation, getVaultSettings } from "./domain/vault-settings";
import { readProjectWorkflow, saveProjectWorkflow } from "./domain/project-workflow";
import {
  getBrokerSettings,
  mintBrokerToken,
  recordBillingEvidence,
  revokeBrokerAccount,
  saveBrokerAccount,
  saveBrokerVaultKey,
} from "./domain/credential-broker";
import {
  approveClientDevice,
  listClientDeviceViews,
  rejectClientDevice,
  removeClientDevice,
} from "./domain/client-devices";
import { trackerDriver } from "./domain/trackers";
import { listProjectIntegrationViews } from "./domain/project-integrations";
import { registerRoutingRoutes } from "./routing-routes";
import type { RepoManager } from "./domain/repo-manager";
import type { EventStore, StreamMessage } from "./domain/store";
import type { TerminalManager } from "./domain/terminals";
import { comparisonDiff, FORGE_ACCESS_PATH, forgeTerminalMessage } from "./domain/forge-workspace";
import { TOOL_APPROVAL_PATH } from "./domain/tools";
import { detectProviders, providerForRemote, repositoryOwners, type BranchComparison } from "./domain/providers";
import { RepositoryCi } from "./domain/repository-ci";
import { getProjectVault } from "./domain/project-vault";
import {
  listHarnessViews,
  listProjectViews,
  listRuntimeViews,
  listWorkstreamViews,
  loadProjectView,
  loadSnapshot,
  loadWorkstreamView,
  parseStoredChange,
} from "./domain/views";
import { listAccounts } from "./domain/accounts";

type Row = Record<string, any>;

interface Deps {
  db: Db;
  store: EventStore;
  commands: CommandService;
  repos: RepoManager;
  updates: AppUpdater;
  changes: ChangeRequestSync;
  terminals: TerminalManager;
  noteCaptures: NoteCaptureService;
  hub: WorkerHub;
  environments?: EnvironmentService;
  /** Live CI; the server builds it with the observer that records each reading. */
  repositoryCi?: RepositoryCi;
}

/** Invalid input reads like every other route's: the first issue's message, not zod's issue list as JSON. */
function commandParseError(err: unknown): string {
  if (err && typeof err === "object" && (err as { name?: string }).name === "ZodError") {
    return (err as { issues: Array<{ message?: string }> }).issues[0]?.message ?? "Invalid input";
  }
  return err instanceof Error ? err.message : String(err);
}

function sseWrite(reply: FastifyReply, payload: string) {
  reply.raw.write(payload);
}

export function registerRoutes(app: FastifyInstance, deps: Deps) {
  const { db, store, commands, repos, updates, changes, terminals, noteCaptures, hub, environments } = deps;
  const repositoryCi = deps.repositoryCi ?? new RepositoryCi(db);
  registerRoutingRoutes(app, db);

  app.get("/api/health", async () => ({ ok: true, now: new Date().toISOString() }));

  app.get("/api/version", async () => updates.snapshot());

  // Served by the Rust server (apps/server/src/routes/settings.rs); kept as the
  // reference tests/parity.rs holds it to. Saving settings is still served here.
  app.get("/api/settings", async () => appSettingsView(db));

  // PUT/POST /api/settings and the app.settings.update command are served by
  // the Rust server (apps/server); kept as the reference tests/parity.rs holds it to.
  const saveSettings = async (body: unknown, reply: FastifyReply) => {
    let command;
    try {
      command = parseCommand({ type: "app.settings.update", payload: body ?? {} });
    } catch (err) {
      return reply.code(400).send({ ok: false, error: commandParseError(err) });
    }
    const result = await commands.execute(command, "local-user");
    if (!result.ok) return reply.code(400).send(result);
    return result;
  };

  app.put("/api/settings", async (req: FastifyRequest<{ Body: unknown }>, reply) =>
    saveSettings(req.body, reply),
  );
  app.post("/api/settings", async (req: FastifyRequest<{ Body: unknown }>, reply) =>
    saveSettings(req.body, reply),
  );

  /**
   * The update poll doubles as the automatic-update tick. Applying here keeps
   * the decision on the server, where it can see active runs, and means an
   * automatic update never fires as a side effect of a run finishing.
   */
  app.get("/api/updates", async () => {
    const settings = await loadAppSettings(db);
    let activeRuns = await countActiveRuns(db);
    const status = await updates.check();
    const decision = resolveUpdateAction({
      autoUpdate: settings.autoUpdate,
      behind: status.behind,
      activeRuns,
    });

    let applied = false;
    let autoUpdateError: string | undefined;

    if (decision.action === "apply") {
      const result = await commands.execute({ type: "app.update", payload: {} }, "system:auto-update");
      applied = result.ok;
      if (!result.ok) {
        autoUpdateError = result.error;
        // A run can be queued between the count and the command's own guard.
        activeRuns = await countActiveRuns(db);
      }
    }

    return {
      ...status,
      behind: applied ? false : status.behind,
      autoUpdate: settings.autoUpdate,
      activeRuns,
      waitingForRun: !applied && settings.autoUpdate && status.behind && activeRuns > 0,
      applied,
      ...(autoUpdateError ? { autoUpdateError } : {}),
    };
  });

  // Images are referenced by id from the event log, so the timeline can render
  // them without holding a browser-side object URL that dies on reload.
  app.get("/api/attachments/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    // Bytes live on disk; the database only knows where.
    const stored = await readAttachment(db, req.params.id);
    if (!stored) return reply.code(404).send({ error: "not found" });
    return reply
      .header("cache-control", "private, max-age=31536000, immutable")
      .header("x-content-type-options", "nosniff")
      .type(stored.mimeType || "application/octet-stream")
      .send(stored.bytes);
  });

  app.get("/api/snapshot", async () => loadSnapshot(db));

  /**
   * What this project can actually run for a design review.
   *
   * Modes and reference packs are derived from harnesses detected on online
   * runtimes plus the project's harness policy. Unsupported modes stay visible
   * with a reason; they are not hidden or silently replaced by a placeholder.
   */
  app.get(
    "/api/design/capabilities",
    async (req: FastifyRequest<{ Querystring: { projectId?: string } }>, reply) => {
      const projectId = req.query.projectId?.trim();
      if (!projectId) return reply.code(400).send({ error: "projectId is required" });
      const project = await db.one<Row>(`select id from projects where id = $1`, [projectId]);
      if (!project) return reply.code(404).send({ error: "unknown project" });
      return { capabilities: await loadDesignCapabilities(db, projectId) };
    },
  );

  /** Reviews attached to a project, a design ticket or the feature it serves. */
  app.get(
    "/api/design/reviews",
    async (
      req: FastifyRequest<{
        Querystring: { projectId?: string; projectTaskId?: string; designForTaskId?: string };
      }>,
    ) => {
      return {
        reviews: await listDesignReviewSummaries(db, {
          projectId: req.query.projectId?.trim() || undefined,
          projectTaskId: req.query.projectTaskId?.trim() || undefined,
          designForTaskId: req.query.designForTaskId?.trim() || undefined,
        }),
      };
    },
  );

  /** One review with every version, gate decision and pinned spec id. */
  app.get("/api/design/reviews/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const review = await loadDesignReviewView(db, req.params.id);
    if (!review) return reply.code(404).send({ error: "unknown design review" });
    return { review };
  });

  /**
   * A project's environment inventory, current state and production candidate.
   *
   * Reads may seed a derived inventory for a project that never declared one.
   * State is only ever what a provider reported: when none can be queried the
   * environment is returned as `unknown` instead of being guessed.
   */
  app.get(
    "/api/projects/:id/environments",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const project = await db.one<Row>(`select id from projects where id = $1`, [req.params.id]);
      if (!project) return reply.code(404).send({ error: "not found" });
      if (!environments) return reply.code(503).send({ error: "Environment inventory is not available." });
      return { ledger: await environments.ledger(req.params.id) };
    },
  );

  app.get("/api/projects", async () => ({ projects: await listProjectViews(db) }));

  /**
   * One project with its repositories.
   *
   * The collection is part of the project aggregate, so a client can inspect
   * the whole combination without a second round trip per repository.
   */
  app.get("/api/projects/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const project = await loadProjectView(db, req.params.id);
    if (!project) return reply.code(404).send({ error: "not found" });
    return { project };
  });

  app.get("/api/projects/:id/vault", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const project = await db.one(`select id from projects where id = $1`, [req.params.id]);
    if (!project) return reply.code(404).send({ error: "not found" });
    return { vault: await getProjectVault(db, req.params.id) };
  });

  /** A project's stored workflow, or the default when it never saved one (`domain/project-workflow`). */
  app.get("/api/projects/:id/workflow", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const answer = await readProjectWorkflow(db, req.params.id);
    return reply.code(answer.status).send(answer.body);
  });
  app.put("/api/projects/:id/workflow", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const answer = await saveProjectWorkflow({ db, store }, req.params.id, req.body);
    return reply.code(answer.status).send(answer.body);
  });

  /**
   * The project's MCP servers for its MCPs tab: each one's state, which of its
   * credentials are stored (never a value) and the agents granted it, plus the
   * agents the project can grant. Writes are the `project.mcp.*` commands.
   */
  app.get("/api/projects/:id/mcps", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const view = await listProjectMcps(db, req.params.id);
    if (!view) return reply.code(404).send({ ok: false, error: "Unknown project" });
    return view;
  });

  /**
   * Where the browser returns after signing in to an OAuth MCP server
   * (`project.mcp.oauth.start`). Public: the single-use `state` it carries is
   * the proof, and its code is exchanged for tokens that go straight to the
   * project credential store. The answer is a page saying the server is
   * connected, or why it is not.
   */
  app.get(MCP_OAUTH_CALLBACK_PATH, async (req: FastifyRequest<{ Querystring: Record<string, string | undefined> }>, reply) => {
    const query = req.query ?? {};
    const result = await finishMcpOAuth(db, {
      state: query.state,
      code: query.code,
      error: query.error,
      error_description: query.error_description,
    });
    store.bus.emit("message", { kind: "projects" });
    return reply
      .code(result.ok ? 200 : 400)
      .header("cache-control", "no-store")
      .type("text/html; charset=utf-8")
      .send(callbackPage(result));
  });

  app.get("/api/forges/repository-owners", async () => repositoryOwners());

  /**
   * Tracker connections for one project.
   *
   * The same collection is embedded in `GET /api/projects/:id`; this endpoint
   * exists so an integration panel can refresh without re-reading every
   * project or workstream.
   */
  app.get(
    "/api/projects/:id/integrations",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const project = await db.one<Row>(`select id from projects where id = $1`, [req.params.id]);
      if (!project) return reply.code(404).send({ error: "not found" });
      return {
        integrations: await listProjectIntegrationViews(db, req.params.id, trackerDriver),
      };
    },
  );

  app.post(
    "/api/projects/:id/integrations/:integrationId/sync",
    async (req: FastifyRequest<{ Params: { id: string; integrationId: string } }>, reply) => {
      const result = await commands.execute(
        {
          type: "project.integration.sync",
          payload: { projectId: req.params.id, integrationId: req.params.integrationId },
        },
        "local-user",
      );
      if (!result.ok) return reply.code(400).send(result);
      return result;
    },
  );

  /**
   * The project-management read model.
   *
   * Filters are optional and server-side so a board scoped to several projects
   * does not have to download the whole board. The web client still filters
   * instantly while dragging; this is for correctness, not just performance.
   */
  app.get(
    "/api/project-tasks",
    async (req: FastifyRequest<{ Querystring: { projectId?: string; projectIds?: string } }>) => {
      const ids = new Set<string>();
      if (req.query.projectId) ids.add(req.query.projectId);
      for (const id of (req.query.projectIds ?? "").split(",")) {
        const trimmed = id.trim();
        if (trimmed) ids.add(trimmed);
      }
      return { tasks: await listProjectTaskViews(db, [...ids]) };
    },
  );

  /**
   * One task with everything the detail view needs. The list endpoint omits the
   * objective, so opening a task reads it here instead of shipping every
   * objective with the board.
   */
  app.get("/api/project-tasks/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const task = await getProjectTaskView(db, req.params.id);
    if (!task) return reply.code(404).send({ ok: false, error: "Unknown task" });
    return { task };
  });

  /**
   * A project's rough notes.
   *
   * Search and lifecycle filters run server-side so the collection never has
   * to ship every note body or read across projects. Archived notes are hidden
   * by default; the Archived filter opts in explicitly.
   */
  app.get(
    "/api/projects/:projectId/notes",
    async (
      req: FastifyRequest<{
        Params: { projectId: string };
        Querystring: {
          status?: string;
          q?: string;
          includeArchived?: string;
          includeDismissed?: string;
        };
      }>,
      reply,
    ) => {
      const project = await db.one<Row>(`select id from projects where id = $1`, [req.params.projectId]);
      if (!project) return reply.code(404).send({ ok: false, error: "Unknown project" });
      const requested = req.query.status?.trim();
      if (requested && !PROJECT_NOTE_STATUSES.includes(requested as any)) {
        return reply.code(400).send({ ok: false, error: "Unknown note status" });
      }
      const includeArchived =
        req.query.includeArchived === "1" || req.query.includeArchived === "true";
      const includeDismissed =
        req.query.includeDismissed === "1" || req.query.includeDismissed === "true";
      return {
        notes: await listProjectNoteViews(db, req.params.projectId, {
          ...(requested ? { status: requested as (typeof PROJECT_NOTE_STATUSES)[number] } : {}),
          query: req.query.q ?? "",
          includeArchived,
          includeDismissed,
        }),
      };
    },
  );

  /** One note with its body, scoped to the project in the route. */
  app.get(
    "/api/projects/:projectId/notes/:noteId",
    async (req: FastifyRequest<{ Params: { projectId: string; noteId: string } }>, reply) => {
      const project = await db.one<Row>(`select id from projects where id = $1`, [req.params.projectId]);
      if (!project) return reply.code(404).send({ ok: false, error: "Unknown project" });
      const note = await getProjectNoteViewWithTransfers(db, req.params.projectId, req.params.noteId);
      if (!note) return reply.code(404).send({ ok: false, error: "Unknown note" });
      return { note };
    },
  );

  /**
   * The global capture tray.
   *
   * This is the only note list that is not scoped to a project: it contains
   * intake/routing records, not the note store. Filed rows point at their
   * project note so "open" stays one action.
   */
  app.get("/api/note-captures", async () => ({ captures: await noteCaptures.list() }));

  app.get(
    "/api/note-captures/:id",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const capture = await noteCaptures.get(req.params.id);
      if (!capture) return reply.code(404).send({ ok: false, error: "Unknown note capture" });
      return { capture };
    },
  );

  // Conductor's catalog is read on demand, never cached across process starts:
  // the user can keep working in Conductor while Autopilot is open.
  app.get("/api/import/conductor", async () => loadConductorImportStatus(db));

  app.get("/api/runtimes", async () => ({ runtimes: await listRuntimeViews(db) }));

  // The names behind reference ids in chat text. The Rust server serves this;
  // see domain/references.ts.
  app.get(
    "/api/references",
    async (req: FastifyRequest<{ Querystring: { ids?: string } }>, reply) => {
      const ids = parseReferenceIds(req.query.ids ?? "");
      if (ids.length > MAX_REFERENCE_IDS) {
        return reply
          .code(400)
          .send({ ok: false, error: `Ask for at most ${MAX_REFERENCE_IDS} references at once.` });
      }
      return { references: await resolveReferences(db, ids) };
    },
  );

  /**
   * The install's credential vault as ciphertext plus recipient metadata.
   *
   * The native app needs the recovery wrap to restore the vault on a fresh
   * device. The response carries no vault key, no credential value and no
   * credential ciphertext: writes are the only path that touches a credential.
   */
  app.get("/api/vault", async () => ({ vault: await getVault(db) }));

  /**
   * The Settings screen: credential metadata, devices, the vault and its audit
   * ledger. No credential value or ciphertext is returned here.
   */
  app.get("/api/vault/settings", async () => getVaultSettings(db));

  /**
   * Ciphertext for the one client action that rotates the vault key.
   *
   * The native app opens each value locally, generates a new key, re-encrypts
   * and sends the result back as one atomic command. The control plane never
   * sees a key or a plaintext value on this path.
   */
  app.get("/api/vault/rotation", async () => getVaultRotation(db));

  /**
   * Environment access grants. The app reads them, stores an issued credential
   * (ciphertext only), marks a setup step the user performed, and revokes.
   * Identity and write decisions are approvals, decided where every approval
   * is; they are not routes.
   */
  app.get("/api/access-grants", async (req, reply) => {
    const projectId = String((req.query as Record<string, unknown>)?.projectId ?? "").trim();
    if (!projectId) return reply.code(400).send({ ok: false, error: "projectId is required" });
    return { grants: await listGrants(db, projectId) };
  });

  /** Settings › External access: every grant across projects, with pending requests and approved writes. */
  app.get("/api/access-inventory", async () => ({ grants: await listAccessInventory(db) }));

  app.post(
    "/api/access-grants/:id/credential",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const body = (req.body ?? {}) as Record<string, unknown>;
      const result = await storeAccessCredential({ db, store }, req.params.id, body.ciphertext);
      if (!result.ok) return reply.code(400).send({ ok: false, error: result.error });
      return { ok: true, grant: result.grant };
    },
  );

  app.post(
    "/api/access-grants/:id/steps/:stepId/complete",
    async (req: FastifyRequest<{ Params: { id: string; stepId: string } }>, reply) => {
      const result = await completeSetupStep({ db, store }, req.params.id, req.params.stepId);
      if (!result.ok) return reply.code(400).send({ ok: false, error: result.error });
      return { ok: true, grant: result.grant };
    },
  );

  app.post(
    "/api/access-grants/:id/revoke",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const result = await revokeAccess({ db, store }, req.params.id);
      if (!result.ok) return reply.code(404).send({ ok: false, error: result.error });
      return { ok: true, grant: result.grant };
    },
  );

  /**
   * The credential broker's Settings read: accounts, harness readiness and the
   * broker's public key. Metadata only; a refresh or access token never appears.
   */
  app.get("/api/broker/settings", async () => getBrokerSettings(db));

  /**
   * The mint endpoint workers call. It is public at the auth layer because the
   * bearer capability minted for one lease is the authority, not the operator
   * session: a Grok helper runs as a child of the harness and has no session.
   * The capability is checked against the active lease, the runtime's approval
   * state and the account generation on every call.
   */
  app.post("/api/broker/mint", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const header = String(req.headers.authorization ?? "");
    const token = header.startsWith("Bearer ")
      ? header.slice("Bearer ".length).trim()
      : typeof body.token === "string"
        ? body.token.trim()
        : "";
    const result = await mintBrokerToken(db, token, { forceRefresh: body.forceRefresh === true });
    if (!result.ok) {
      const status =
        result.code === "capability_invalid"
          ? 401
          : result.code === "broker_unavailable"
            ? 503
            : result.code === "account_needs_reconnect" || result.code === "account_revoked"
              ? 409
              : 400;
      return reply.code(status).send({ ok: false, code: result.code, error: result.error });
    }
    // The response carries a short-lived access token. It is never logged or
    // written to the event stream; the worker keeps it in memory only.
    return { ok: true, ...result.token };
  });

  /** Seal the install vault key to the broker's X25519 public key. */
  app.post("/api/broker/vault-key", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await saveBrokerVaultKey(db, {
      envelope: body.envelope,
      fingerprint: body.fingerprint,
    });
    if (!result.ok) return reply.code(400).send({ ok: false, error: result.error });
    return { ok: true, fingerprint: result.fingerprint };
  });

  /** Every account across harnesses (Settings → Accounts). */
  app.get("/api/accounts", async () => ({ accounts: await listAccounts(db) }));

  /** Connect (or reconnect) one subscription account. */
  app.post("/api/broker/accounts", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await saveBrokerAccount(db, {
      harnessId: body.harnessId,
      displayName: body.displayName,
      accountId: body.accountId,
      planType: body.planType,
      profileId: body.profileId,
      ciphertext: body.ciphertext,
      tokenEndpoint: body.tokenEndpoint,
      clientId: body.clientId,
      oauthScope: body.oauthScope,
    });
    if (!result.ok) return reply.code(400).send({ ok: false, error: result.error });
    void hub.pushVault().catch(() => undefined);
    return { ok: true, account: result.account };
  });

  /** Reconnect keeps the same row; the id is the stable identity. */
  app.post(
    "/api/broker/accounts/:id/reconnect",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const body = (req.body ?? {}) as Record<string, unknown>;
      const existing = await db.one<Record<string, any>>(`select * from broker_accounts where id = $1`, [
        req.params.id,
      ]);
      if (!existing) return reply.code(404).send({ ok: false, error: "Unknown subscription account" });
      const result = await saveBrokerAccount(db, {
        harnessId: existing.harness_id,
        displayName: body.displayName ?? existing.display_name,
        accountId: existing.account_id,
        planType: body.planType ?? existing.plan_type,
        ciphertext: body.ciphertext,
        tokenEndpoint: body.tokenEndpoint ?? existing.token_endpoint,
        clientId: body.clientId ?? existing.client_id,
        oauthScope: body.oauthScope ?? existing.oauth_scope,
      });
      if (!result.ok) return reply.code(400).send({ ok: false, error: result.error });
      void hub.pushVault().catch(() => undefined);
      return { ok: true, account: result.account };
    },
  );

  app.post(
    "/api/broker/accounts/:id/revoke",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const result = await revokeBrokerAccount(db, req.params.id);
      if (!result.ok) return reply.code(404).send({ ok: false, error: result.error });
      // Connected runtimes learn the change, so they read (or stop reading) its allowance.
      void hub.pushVault().catch(() => undefined);
      return { ok: true, account: result.account };
    },
  );

  /**
   * Record that a live billing test passed. Only an explicit operator action
   * can move a harness from credit-backed labelling to "subscription proven".
   */
  app.post(
    "/api/broker/accounts/:id/billing-evidence",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      const result = await recordBillingEvidence(db, req.params.id);
      if (!result.ok) return reply.code(404).send({ ok: false, error: result.error });
      return { ok: true, account: result.account };
    },
  );

  app.get("/api/client-devices", async () => ({ devices: await listClientDeviceViews(db) }));

  app.post(
    "/api/client-devices/:id/approve",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      if (!(await approveClientDevice(db, req.params.id, "local-user"))) {
        return reply.code(404).send({ ok: false, error: "Unknown client device" });
      }
      return { ok: true, devices: await listClientDeviceViews(db) };
    },
  );

  app.post(
    "/api/client-devices/:id/reject",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      if (!(await rejectClientDevice(db, req.params.id, "local-user"))) {
        return reply.code(404).send({ ok: false, error: "Unknown client device" });
      }
      return { ok: true, devices: await listClientDeviceViews(db) };
    },
  );

  app.post(
    "/api/client-devices/:id/remove",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      if (!(await removeClientDevice(db, req.params.id, "local-user"))) {
        return reply.code(404).send({ ok: false, error: "Unknown client device" });
      }
      return { ok: true, devices: await listClientDeviceViews(db) };
    },
  );

  /**
   * Approve, reject or remove one runtime.
   *
   * Approval records the operator and time; rejection and removal disconnect
   * the live socket so no further lease is handed to that device. The native
   * app is the only surface for these decisions.
   */
  app.post(
    "/api/runtimes/:id/approve",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      if (!(await approveRuntime(db, req.params.id, "local-user"))) {
        return reply.code(404).send({ ok: false, error: "Unknown runtime" });
      }
      hub.runtimeApproved(req.params.id);
      return { ok: true, runtimes: await listRuntimeViews(db) };
    },
  );

  /** Set how many agents a computer runs at once; `null` follows its worker or the default. */
  app.post(
    "/api/runtimes/:id/limit",
    async (req: FastifyRequest<{ Params: { id: string }; Body: { maxConcurrent?: unknown } }>, reply) => {
      const given = req.body?.maxConcurrent;
      const limit = given === null || given === undefined ? null : Number(given);
      if (limit !== null && !(Number.isInteger(limit) && limit >= 1 && limit <= MAX_AGENTS_PER_COMPUTER)) {
        return reply.code(400).send({ ok: false, error: `Choose a whole number from 1 to ${MAX_AGENTS_PER_COMPUTER}.` });
      }
      if (!(await setRuntimeLimit(db, req.params.id, limit))) {
        return reply.code(404).send({ ok: false, error: "Unknown runtime" });
      }
      await hub.runtimeLimitChanged(req.params.id);
      return { ok: true, runtimes: await listRuntimeViews(db) };
    },
  );

  app.post(
    "/api/runtimes/:id/reject",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      if (!(await rejectRuntime(db, req.params.id, "local-user"))) {
        return reply.code(404).send({ ok: false, error: "Unknown runtime" });
      }
      hub.disconnectRuntime(req.params.id, 4003, "runtime rejected");
      return { ok: true, runtimes: await listRuntimeViews(db) };
    },
  );

  app.post(
    "/api/runtimes/:id/remove",
    async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
      if (!(await removeRuntime(db, req.params.id, "local-user"))) {
        return reply.code(404).send({ ok: false, error: "Unknown runtime" });
      }
      hub.disconnectRuntime(req.params.id, 4004, "runtime removed");
      return { ok: true, runtimes: await listRuntimeViews(db) };
    },
  );

  // Harnesses are detected on each runtime and overlaid onto the platform's
  // catalogue, so "not installed" is a first-class state rather than a 404.
  app.get("/api/harnesses", async () => ({ harnesses: await listHarnessViews(db) }));

  /**
   * Recorded run consumption for the status bar and its detail view.
   *
   * `projectId` scopes the report to one project. `since` is an epoch
   * millisecond boundary (the app session); `period` is the coarser choice the
   * detail view offers. A report with no matching runs is empty, not zeroed.
   */
  app.get(
    "/api/usage",
    async (
      req: FastifyRequest<{
        Querystring: { projectId?: string; since?: string; period?: string };
      }>,
      reply,
    ) => {
      const projectId = req.query.projectId?.trim() || undefined;
      if (projectId) {
        const project = await db.one<Row>(`select id from projects where id = $1`, [projectId]);
        if (!project) return reply.code(404).send({ error: "unknown project" });
      }
      const now = Date.now();
      const requestedSince = Number(req.query.since);
      const since =
        Number.isFinite(requestedSince) && requestedSince > 0 ? new Date(requestedSince) : undefined;
      const period = req.query.period?.trim();
      // `since` wins: it is the app's own session boundary. A period is only a
      // convenience for the detail view's rolling windows.
      const window =
        since ??
        (period === "week"
          ? new Date(now - 7 * 24 * 60 * 60 * 1000)
          : period === "month"
            ? new Date(now - 30 * 24 * 60 * 60 * 1000)
            : undefined);
      return { usage: await loadUsageReport(db, { projectId, since: window }) };
    },
  );

  // Where changes can go: GitHub, GitLab, or the local mirror. Absence of
  // credentials is reported, not hidden, so the UI can explain itself.
  app.get(
    "/api/providers",
    async (req: FastifyRequest<{ Querystring: { refresh?: string } }>) => ({
      providers: await detectProviders(req.query.refresh === "1"),
    }),
  );

  app.get(
    "/api/workstreams",
    async (req: FastifyRequest<{ Querystring: { archived?: string } }>) => {
      const archived = req.query.archived === "1" || req.query.archived === "true";
      return { workstreams: await listWorkstreamViews(db, archived) };
    },
  );

  app.get("/api/workstreams/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const view = await loadWorkstreamView(db, req.params.id);
    if (!view) return reply.code(404).send({ error: "not found" });
    return view;
  });

  /**
   * The ticket and starting context of the workstream's latest run,
   * read-only, with whether the live ticket has changed since. A run that
   * predates capture reports a missing context instead of live settings.
   */
  app.get("/api/workstreams/:id/task-snapshot", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    if (!(await db.one(`select 1 from workstreams where id = $1`, [req.params.id]))) {
      return reply.code(404).send({ error: "not found" });
    }
    return { ok: true, ...(await workstreamTaskSnapshot(db, req.params.id)) };
  });

  /**
   * Live change-request state. Mergeability is provider state, not event state,
   * so it is read on demand instead of being projected from the log. A failure
   * here is reported verbatim; it must never be mistaken for "mergeable".
   *
   * The read is cached on the workstream and broadcast to every client, so an
   * open detail pane and a stale sidebar converge on the same answer.
   */
  app.get("/api/workstreams/:id/change", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const result = await changes.read(req.params.id);
    if (!result.ok) return reply.code(result.code ?? 400).send({ error: result.error ?? "could not read change request" });
    return { change: result.change };
  });

  app.get(
    "/api/workstreams/:id/events",
    async (
      req: FastifyRequest<{ Params: { id: string }; Querystring: { before?: string; limit?: string } }>,
    ) => {
      // The panel starts at the newest events and pages backwards from the
      // oldest seq it already holds; there is no reason to replay a workstream's
      // whole history just to render its tail.
      const rawBefore = req.query.before;
      const parsedBefore = rawBefore === undefined || rawBefore === "" ? null : Number(rawBefore);
      const before =
        parsedBefore !== null && Number.isFinite(parsedBefore) ? Math.max(0, Math.trunc(parsedBefore)) : null;
      const requested = Number(req.query.limit ?? 500);
      const limit = Number.isFinite(requested) ? Math.min(2000, Math.max(1, Math.trunc(requested))) : 500;
      return store.forWorkstreamPage(req.params.id, { before, limit });
    },
  );

  /**
   * Terminals are live shells in the workstream's checkout, not domain events.
   * They are listed and created here; output streams over SSE and input is
   * POSTed (see `/api/terminals/:id/output` and `/api/terminals/:id/input`).
   */
  const workstreamExists = async (id: string) =>
    Boolean(await db.one(`select id from workstreams where id = $1`, [id]));

  app.get("/api/workstreams/:id/terminals", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    if (!(await workstreamExists(req.params.id))) return reply.code(404).send({ error: "not found" });
    return { terminals: terminals.list(req.params.id) };
  });

  app.post(
    "/api/workstreams/:id/terminals",
    async (
      req: FastifyRequest<{
        Params: { id: string };
        Body: { name?: string; cols?: number; rows?: number };
      }>,
      reply,
    ) => {
      const ws = await db.one<Row>(
        `select w.workspace_mode,
                (select rt.name from runs r join runtimes rt on rt.id = r.runtime_id
                  where r.workstream_id = w.id order by r.created_at desc limit 1) as runtime_name
           from workstreams w where w.id = $1`,
        [req.params.id],
      );
      if (!ws) return reply.code(404).send({ error: "not found" });
      if (ws.workspace_mode === "forge") {
        return reply.code(400).send({ error: forgeTerminalMessage(ws.runtime_name ? String(ws.runtime_name) : null) });
      }
      const body = req.body as { name?: string; cols?: number; rows?: number } | undefined;
      const name = body && typeof body.name === "string" ? body.name : undefined;
      const cols = body && typeof body.cols === "number" && Number.isFinite(body.cols) ? body.cols : undefined;
      const rows = body && typeof body.rows === "number" && Number.isFinite(body.rows) ? body.rows : undefined;
      try {
        const terminal = await terminals.create(req.params.id, { name, cols, rows });
        return { terminal };
      } catch (err) {
        return reply.code(400).send({ error: err instanceof Error ? err.message : String(err) });
      }
    },
  );

  /**
   * Output is a resumable SSE stream so it can share HTTP with the rest of the
   * app. Input is POSTed in small batches by the pane; keeping it out of the
   * output connection means a dropped stream never eats a keystroke.
   */
  app.get("/api/terminals/:id/output", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    reply.hijack();
    const res = reply.raw;
    const opened = terminals.subscribe(req.params.id, (message) => {
      if (res.writableEnded || res.destroyed) return;
      res.write(`data: ${JSON.stringify(message)}\n\n`);
      if (message.type === "exit") {
        // Let the event flush before closing; EventSource would otherwise
        // reconnect to a terminal that no longer exists.
        setTimeout(() => {
          try {
            res.end();
          } catch {
            /* already closed */
          }
        }, 0);
      }
    });

    if (!opened) {
      res.writeHead(404, { "content-type": "application/json" });
      res.end(JSON.stringify({ error: "not found" }));
      return;
    }

    res.writeHead(200, {
      "Content-Type": "text/event-stream; charset=utf-8",
      "Cache-Control": "no-cache, no-transform",
      Connection: "keep-alive",
      "X-Accel-Buffering": "no",
    });
    res.write(
      `data: ${JSON.stringify({ type: "snapshot", terminal: opened.terminal, data: opened.data })}\n\n`,
    );

    // The shell may have exited before this client attached; there will be no
    // further message, so replay the terminal state and close immediately.
    if (opened.terminal.status === "exited") {
      res.write(`data: ${JSON.stringify({ type: "exit", code: opened.terminal.exitCode })}\n\n`);
      res.end();
      opened.unsubscribe();
      return;
    }

    const ping = setInterval(() => {
      if (!res.writableEnded && !res.destroyed) res.write(": ping\n\n");
    }, 20_000);

    req.raw.on("close", () => {
      clearInterval(ping);
      opened.unsubscribe();
    });
  });

  app.post(
    "/api/terminals/:id/input",
    async (
      req: FastifyRequest<{ Params: { id: string }; Body: { data?: string } }>,
      reply,
    ) => {
      const body = req.body as { data?: string } | undefined;
      const data = body && typeof body.data === "string" ? body.data : "";
      if (!data) return reply.code(400).send({ error: "data is required" });
      if (data.length > 64_000) return reply.code(400).send({ error: "input is too large" });
      if (!terminals.write(req.params.id, data)) return reply.code(404).send({ error: "not found" });
      return { ok: true };
    },
  );

  app.delete("/api/terminals/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    if (!terminals.close(req.params.id)) return reply.code(404).send({ error: "not found" });
    return { ok: true };
  });

  app.post(
    "/api/terminals/:id/resize",
    async (req: FastifyRequest<{ Params: { id: string }; Body: { cols?: number; rows?: number } }>, reply) => {
      const body = req.body as { cols?: number; rows?: number } | undefined;
      if (!terminals.resize(req.params.id, body?.cols, body?.rows)) return reply.code(404).send({ error: "not found" });
      return { ok: true };
    },
  );

  /**
   * Planning-view shells: one or more per repository (application), working in
   * that repository's main-branch checkout rather than any workstream's.
   */
  app.get("/api/repositories/:id/terminals", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    if (!(await db.one(`select id from repos where id = $1`, [req.params.id]))) return reply.code(404).send({ error: "not found" });
    return { terminals: terminals.listForRepository(req.params.id) };
  });

  app.post(
    "/api/repositories/:id/terminals",
    async (
      req: FastifyRequest<{ Params: { id: string }; Body: { name?: string; cols?: number; rows?: number } }>,
      reply,
    ) => {
      const repo = await db.one<Row>(`select id, mirror_path, remote_url, default_branch from repos where id = $1`, [req.params.id]);
      if (!repo) return reply.code(404).send({ error: "not found" });
      const body = req.body as { name?: string; cols?: number; rows?: number } | undefined;
      try {
        const cwd = await repos.ensureMainCheckout(
          String(repo.id),
          String(repo.mirror_path),
          repo.remote_url ? String(repo.remote_url) : null,
          String(repo.default_branch || "main"),
        );
        const terminal = await terminals.createForRepository(String(repo.id), cwd, {
          name: typeof body?.name === "string" ? body.name : undefined,
          cols: typeof body?.cols === "number" ? body.cols : undefined,
          rows: typeof body?.rows === "number" ? body.rows : undefined,
        });
        return { terminal };
      } catch (err) {
        return reply.code(400).send({ error: err instanceof Error ? err.message : String(err) });
      }
    },
  );

  const setArchived = async (id: string, archived: boolean, reply: FastifyReply) => {
    const result = await commands.execute(
      { type: archived ? "workstream.archive" : "workstream.unarchive", payload: { workstreamId: id } },
      "local-user",
    );
    if (!result.ok) return reply.code(400).send(result);
    return result;
  };

  /**
   * Live CI for the repository a workstream works in, read through whichever
   * provider the repository's CI is assigned to. Read-only: nothing here
   * re-runs, cancels or merges.
   */
  const ciError = (err: unknown, reply: FastifyReply) => {
    const message = err instanceof Error ? err.message : String(err);
    const failure = (err as { failure?: string }).failure;
    // Distinct from 401, which a client reads as "your token is gone".
    const status = failure === "denied" ? 403 : failure === "no_connection" ? 409 : failure ? 502 : message.startsWith("unknown") ? 404 : 400;
    return reply.code(status).send({ error: message, ...(failure ? { failure } : {}) });
  };
  app.get("/api/workstreams/:id/ci", async (req: FastifyRequest<{ Params: { id: string } }>, reply) =>
    repositoryCi.view(req.params.id).catch((err) => ciError(err, reply)),
  );
  app.put(
    "/api/workstreams/:id/ci-source",
    async (req: FastifyRequest<{ Params: { id: string }; Body: { provider?: string | null; target?: string | null } }>, reply) => {
      try {
        await repositoryCi.assign(req.params.id, req.body?.provider ?? null, req.body?.target ?? null);
        return await repositoryCi.view(req.params.id);
      } catch (err) {
        return ciError(err, reply);
      }
    },
  );
  app.get(
    "/api/workstreams/:id/ci/runs/:runId",
    async (req: FastifyRequest<{ Params: { id: string; runId: string } }>, reply) =>
      repositoryCi.run(req.params.id, req.params.runId).catch((err) => ciError(err, reply)),
  );
  /** The default branch's CI of each repository a project owns. */
  app.get("/api/projects/:id/ci", async (req: FastifyRequest<{ Params: { id: string } }>, reply) =>
    repositoryCi
      .project(req.params.id)
      .then((repositories) => ({ repositories }))
      .catch((err) => ciError(err, reply)),
  );

  app.post("/api/workstreams/:id/archive", async (req: FastifyRequest<{ Params: { id: string } }>, reply) =>
    setArchived(req.params.id, true, reply),
  );
  app.post("/api/workstreams/:id/unarchive", async (req: FastifyRequest<{ Params: { id: string } }>, reply) =>
    setArchived(req.params.id, false, reply),
  );

  /** A diff answer with no changes, and why that is known. */
  const emptyDiff = (note: string, base?: string, head?: string) => ({
    patch: "",
    files: 0,
    additions: 0,
    deletions: 0,
    commits: [],
    ...(base ? { base } : {}),
    ...(head ? { head } : {}),
    note,
    state: "empty",
  });

  /**
   * A diff answer that could not be read. This is not "no changes": the
   * caller must show the reason and offer a retry.
   */
  const unavailableDiff = (note: string, base?: string, head?: string) => ({
    ...emptyDiff(note, base, head),
    state: "unavailable",
  });

  /** Mark a successfully read comparison as changed or genuinely empty. */
  const settleDiff = (payload: Record<string, unknown>) => ({
    state: String(payload.patch ?? "").trim() || Number(payload.files ?? 0) > 0 ? "changed" : "empty",
    ...payload,
  });

  /**
   * A linked change request's own diff.
   *
   * A branch comparison cannot answer after a merge: the base contains the
   * head, and the forge may have deleted the branch. The change request still
   * knows what was reviewed, and a provider that cannot read it says so.
   */
  const readChangeRequestDiff = async (
    ws: Row,
    repo: Row,
  ): Promise<{ comparison: BranchComparison; label: string } | { error: string }> => {
    const remote = String(repo.remote_url ?? "");
    const number = changeRequestNumber(ws.pr_number, ws.pr_url) ?? parseStoredChange(ws.pr_status)?.number ?? null;
    if (!remote || number === null) return { error: "This workstream has no linked change request." };
    const provider = await providerForRemote(remote, ws.pr_provider ?? repo.provider ?? null);
    const noun = provider.changeNoun ?? "change request";
    if (!provider.changeRequestDiff) return { error: `${provider.label} cannot read a ${noun}'s diff.` };
    try {
      const comparison = await provider.changeRequestDiff(remote, number);
      return {
        comparison: { ...comparison, url: ws.pr_url ? String(ws.pr_url) : comparison.url },
        label: provider.label,
      };
    } catch (err) {
      return {
        error: `${provider.label} could not read ${noun} #${number}: ${err instanceof Error ? err.message : String(err)}`,
      };
    }
  };

  /**
   * A forge workspace's changes, read from the forge's comparison: the control
   * plane has no copy of the repository to diff. A comparison that is empty
   * because the branch was already merged, or that fails because the forge
   * deleted the branch, falls back to the linked change request's own diff.
   */
  const forgeDiff = async (
    repo: Row,
    ws: Row,
    base: string,
    head: string,
    unavailable: (note: string, base?: string, head?: string) => unknown,
  ) => {
    if (!repo.remote_url) return unavailable("This repository has no remote to compare on.", base, head);
    if (!head) {
      const change = await readChangeRequestDiff(ws, repo);
      if ("comparison" in change) return comparisonDiff(change.label, change.comparison, base, head);
      return unavailable(change.error, base, head);
    }
    const provider = await providerForRemote(String(repo.remote_url), ws.pr_provider ?? repo.provider ?? null);
    try {
      const comparison = await provider.compare(String(repo.remote_url), base, head);
      if (comparison.files.length === 0) {
        const change = await readChangeRequestDiff(ws, repo);
        if ("comparison" in change) return comparisonDiff(change.label, change.comparison, base, head);
      }
      return comparisonDiff(provider.label, comparison, base, head);
    } catch (err) {
      const reason = `Could not read the changes from ${provider.label}: ${err instanceof Error ? err.message : String(err)}`;
      const change = await readChangeRequestDiff(ws, repo);
      if ("comparison" in change) return comparisonDiff(change.label, change.comparison, base, head);
      return unavailable(`${reason}. ${change.error}`, base, head);
    }
  };

  /**
   * The workstream's changes, whichever way they can be read.
   *
   * An imported Conductor workstream has history on disk before Autopilot has
   * run on it, so the review tab must not say "No run yet". A mirror
   * workstream is diffed from the fork point its branch recorded, never from
   * the current base: after a merge the base contains the branch and that
   * comparison is empty. While a checkout is being written, its working tree
   * is the live answer; otherwise the branch ref is.
   */
  app.get("/api/workstreams/:id/diff", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const ws = await db.one<Row>(`select * from workstreams where id = $1`, [req.params.id]);
    if (!ws) return reply.code(404).send({ error: "unknown workstream" });
    if (!ws.repo_id) return unavailableDiff("No repository linked to this workstream.");
    const repo = await db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo) return unavailableDiff("No repository linked to this workstream.");

    const base = String(ws.base_branch || repo.default_branch || "main");
    const head = String(ws.branch || "");
    if (ws.workspace_mode === "forge") return settleDiff((await forgeDiff(repo, ws, base, head, unavailableDiff)) as Record<string, unknown>);
    // Reading the mirror now would queue this request behind the clone.
    if (ws.repo_ready === false) {
      return unavailableDiff("The repository is not prepared for this workstream yet.", base, head);
    }
    if (!head) return unavailableDiff("This workstream has no branch.", base);

    // An imported workstream may still live in Conductor's checkout, including
    // uncommitted work that a mirror clone cannot see. Read that working tree
    // directly when it is available.
    const externalPath =
      ws.external_path && existsSync(String(ws.external_path)) && existsSync(`${String(ws.external_path)}/.git`)
        ? String(ws.external_path)
        : null;
    if (externalPath) {
      const baseRef = (await repos.hasRef(externalPath, base)) ? base : "HEAD";
      try {
        const diff = await repos.diffWorktree(externalPath, baseRef);
        const numstat = await repos.diffNumstatWorktree(externalPath, baseRef);
        const commits = await repos.logRange(externalPath, `${baseRef}..HEAD`).catch(() => []);
        return settleDiff({
          patch: diff.patch,
          files: diff.files,
          additions: diff.additions,
          deletions: diff.deletions,
          numstat,
          commits,
          base,
          head,
          ...(baseRef === "HEAD" ? { note: `${base} is not available locally; showing uncommitted changes.` } : {}),
        });
      } catch {
        // Fall through to the mirror; a stale checkout must not hide the branch.
      }
    }

    const localSource = repo.source_path && existsSync(repo.source_path) ? String(repo.source_path) : null;
    const source = localSource ?? (repo.remote_url ? String(repo.remote_url) : null);

    let repoPath = String(repo.mirror_path);
    try {
      repoPath = await repos.prepareMirror(String(repo.id), localSource, repo.remote_url ? String(repo.remote_url) : null);
    } catch (err) {
      return unavailableDiff(`Could not prepare the repository mirror: ${err instanceof Error ? err.message : String(err)}`, base, head);
    }

    const branchRef = `refs/heads/${head}`;
    if (localSource) {
      // A local Conductor checkout is cheap to refresh and is the branch's
      // source of truth until Autopilot starts committing to the mirror.
      await repos.fetchBranch(repoPath, localSource, head).catch(() => undefined);
    } else if (!(await repos.hasRef(repoPath, branchRef)) && source) {
      await repos.fetchBranch(repoPath, source, head).catch(() => undefined);
    }
    if (!(await repos.hasRef(repoPath, branchRef))) {
      // The branch may have been deleted by the forge after its merge; the
      // change request still holds the change that was reviewed.
      const change = await readChangeRequestDiff(ws, repo);
      if ("comparison" in change) return settleDiff(comparisonDiff(change.label, change.comparison, base, head));
      return unavailableDiff(
        `The branch ${head} is not available locally yet.${"error" in change ? ` ${change.error}` : ""}`,
        base,
        head,
      );
    }

    let baseRef = `refs/heads/${base}`;
    if (!(await repos.hasRef(repoPath, baseRef))) {
      const tracking = `refs/remotes/origin/${base}`;
      if (await repos.hasRef(repoPath, tracking)) baseRef = tracking;
      else if (repo.remote_url) {
        baseRef = await repos
          .fetchBase(repoPath, String(repo.remote_url), base)
          .then((fetched) => fetched.ref)
          .catch(() => baseRef);
      }
    }
    if (!(await repos.hasRef(repoPath, baseRef))) {
      return unavailableDiff(`The base branch ${base} is not available locally yet.`, base, head);
    }

    const branchHead = await repos.revParse(repoPath, branchRef);
    const baseHead = await repos.revParse(repoPath, baseRef).catch(() => null);
    // The base contains the branch once it has been merged (a fast-forward
    // makes them the same commit). Then only the recorded fork point can say
    // what the workstream changed; before that, the merge base with the current
    // base is the right start and leaves out base commits the branch merged.
    const merged = baseHead !== null && (await repos.isAncestor(repoPath, branchHead, baseHead));
    const recordedBase = ws.branch_base_sha ? String(ws.branch_base_sha) : null;
    const fork =
      merged && recordedBase !== null && (await repos.isAncestor(repoPath, recordedBase, branchHead))
        ? recordedBase
        : null;
    if (merged && fork === null) {
      // A branch that never got a fork point but is already contained in the
      // base without the workstream being done has no work of its own.
      if (ws.status !== "done") return emptyDiff("No changes on this branch.", base, head);
      // Without a fork point a merged base would be diffed backwards; the
      // linked change request still knows what was merged.
      const change = await readChangeRequestDiff(ws, repo);
      if ("comparison" in change) return settleDiff(comparisonDiff(change.label, change.comparison, base, head));
      return unavailableDiff(
        `This workstream is merged; its pre-merge base was not recorded, so its changes cannot be reconstructed.${
          "error" in change ? ` ${change.error}` : ""
        }`,
        base,
        head,
      );
    }
    const compareBase = fork ?? (await repos.mergeBase(repoPath, baseRef, branchHead)) ?? baseRef;

    // A checkout that is on the branch head is the live working tree. A stale
    // checkout (a git worker pushed from its own copy) is not: read the branch.
    const home = repos.homePath(String(ws.id));
    const atHome = existsSync(`${home}/.git`) ? await repos.revParse(home, "HEAD").catch(() => null) : null;
    if (atHome === branchHead) {
      try {
        const diff = await repos.diffWorktree(home, compareBase);
        const numstat = await repos.diffNumstatWorktree(home, compareBase);
        const commits = await repos.logRange(home, `${compareBase}..HEAD`).catch(() => []);
        return settleDiff({
          patch: diff.patch,
          files: diff.files,
          additions: diff.additions,
          deletions: diff.deletions,
          numstat,
          commits,
          base,
          head,
        });
      } catch {
        // The checkout was mid-write; the branch is the stable answer.
      }
    }

    try {
      const diff = await repos.diff(repoPath, compareBase, branchHead);
      const numstat = await repos.diffNumstat(repoPath, compareBase, branchHead);
      const commits = await repos.logRange(repoPath, `${compareBase}..${branchHead}`).catch(() => []);
      return settleDiff({
        patch: diff.patch,
        files: diff.files,
        additions: diff.additions,
        deletions: diff.deletions,
        numstat,
        commits,
        base,
        head,
      });
    } catch (err) {
      return reply.code(500).send({ error: err instanceof Error ? err.message : String(err) });
    }
  });

  app.get("/api/runs/:id/diff", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const run = await db.one<Row>(`select * from runs where id = $1`, [req.params.id]);
    if (!run) return reply.code(404).send({ error: "unknown run" });
    const ws = await db.one<Row>(`select * from workstreams where id = $1`, [run.workstream_id]);
    if (!ws?.repo_id) return emptyDiff("no repository");
    const repo = await db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo) return emptyDiff("no repository");

    const base = run.base_sha ?? ws.base_branch;
    const head = run.branch ?? ws.branch;
    if (ws.workspace_mode === "forge") {
      return settleDiff((await forgeDiff(repo, ws, String(base), String(head), unavailableDiff)) as Record<string, unknown>);
    }
    const repoPath = repo.mirror_path;
    try {
      const hasHead = await repos.hasRef(repoPath, `refs/heads/${head}`);
      if (!hasHead) return { patch: "", files: 0, additions: 0, deletions: 0, commits: [], base, head };
      const diff = await repos.diff(repoPath, base, head);
      const numstat = await repos.diffNumstat(repoPath, base, head);
      const logOut = await repos.logRange(repoPath, `${base}..${head}`).catch(() => []);
      return {
        patch: diff.patch,
        files: diff.files,
        additions: diff.additions,
        deletions: diff.deletions,
        numstat,
        commits: logOut,
        base,
        head,
      };
    } catch (err) {
      return reply.code(500).send({ error: err instanceof Error ? err.message : String(err) });
    }
  });

  /**
   * Durable, resumable event stream. The cursor is a seq, not a timestamp:
   * reconnect replays from the client's last seq, so a dropped socket costs
   * nothing but latency.
   */
  app.get("/api/stream", async (req: FastifyRequest<{ Querystring: { cursor?: string } }>, reply) => {
    reply.hijack();
    const res = reply.raw;
    res.writeHead(200, {
      "Content-Type": "text/event-stream; charset=utf-8",
      "Cache-Control": "no-cache, no-transform",
      Connection: "keep-alive",
      "X-Accel-Buffering": "no",
    });
    res.write("retry: 1000\n\n");

    const headerCursor = Number(req.headers["last-event-id"] ?? 0) || 0;
    let cursor = Math.max(Number(req.query.cursor ?? 0) || 0, headerCursor);

    const sendEvent = (seq: number, json: string) => {
      sseWrite(reply, `id: ${seq}\ndata: ${json}\n\n`);
    };

    // Subscribe before replaying and buffer live messages, so an event that
    // lands while history is being read cannot overtake it or fall into the
    // gap between the backlog query and the subscription.
    let replaying = true;
    const pending: StreamMessage[] = [];

    const onMessage = (msg: StreamMessage) => {
      if (replaying) {
        pending.push(msg);
        return;
      }
      if (msg.kind === "event" || (msg.kind === "chat" && msg.event)) {
        cursor = Math.max(cursor, msg.seq);
        sendEvent(msg.seq, JSON.stringify(msg));
      } else {
        sseWrite(reply, `data: ${JSON.stringify(msg)}\n\n`);
      }
    };

    store.bus.on("message", onMessage);

    let closed = false;
    const ping = setInterval(() => {
      if (!closed) sseWrite(reply, `: ping\n\n`);
    }, 20000);

    req.raw.on("close", () => {
      closed = true;
      clearInterval(ping);
      store.bus.off("message", onMessage);
    });

    // Replay anything the client missed while disconnected. Page through the
    // whole backlog: a single capped query skipped every event after the first
    // page, which left recent workstreams with an empty activity feed after a
    // restart.
    try {
      for (;;) {
        if (closed) return;
        // Workstream rows replay as `kind: "event"`, other chats as
        // `kind: "chat"`; both advance the one cursor.
        const backlog = await store.replaySince(cursor, 1000);
        if (closed) return;
        for (const msg of backlog) {
          sendEvent(msg.seq, JSON.stringify(msg));
          cursor = msg.seq;
        }
        if (backlog.length < 1000) break;
        // Give live traffic a chance to drain between pages.
        await new Promise<void>((resolve) => setImmediate(resolve));
      }
      const snapshot = await loadSnapshot(db);
      sseWrite(reply, `data: ${JSON.stringify({ kind: "snapshot", snapshot })}\n\n`);
    } catch {
      /* keep the stream alive regardless */
    } finally {
      replaying = false;
    }

    if (closed) return;

    // Deliver messages that arrived during replay. Events at or before the
    // cursor were already replayed; other message kinds are idempotent hints.
    for (const msg of pending) {
      if (msg.kind === "event" || (msg.kind === "chat" && msg.event)) {
        if (msg.seq <= cursor) continue;
        cursor = msg.seq;
        sendEvent(msg.seq, JSON.stringify(msg));
      } else {
        sseWrite(reply, `data: ${JSON.stringify(msg)}\n\n`);
      }
    }
    pending.length = 0;
  });

  /**
   * Run-scoped tools.
   *
   * The worker gives the harness an executable that calls these endpoints with
   * a bearer token minted for its lease. This keeps the capability with the run
   * instead of pretending the single-user UI session is an agent identity. The
   * token travels as a bearer header, or in the body for simple clients.
   */
  const runToken = (headers: Record<string, unknown>, body: Record<string, unknown>): string => {
    const header = String(headers.authorization ?? "");
    if (header.startsWith("Bearer ")) return header.slice("Bearer ".length).trim();
    return typeof body.token === "string" ? body.token.trim() : "";
  };

  const toolResultStatus = (result: { ok: boolean; error?: string }) =>
    result.ok ? 200 : /token/i.test(result.error ?? "") ? 401 : 400;

  const requestOpenChange = async (headers: Record<string, unknown>, body: Record<string, unknown>) => {
    const token = runToken(headers, body);
    const result = await commands.requestChange({
      token,
      title: typeof body.title === "string" ? body.title : undefined,
      body: typeof body.body === "string" ? body.body : undefined,
      description: typeof body.description === "string" ? body.description : undefined,
      draft: body.draft === true,
      reproduced: typeof body.reproduced === "string" ? body.reproduced : undefined,
      followUps: body.followUps,
    });
    return { status: toolResultStatus(result), payload: result };
  };

  const openChangeTool = async (req: FastifyRequest, reply: FastifyReply) => {
    const outcome = await requestOpenChange(
      req.headers as Record<string, unknown>,
      (req.body ?? {}) as Record<string, unknown>,
    );
    return reply.code(outcome.status).send(outcome.payload);
  };

  /**
   * Store a screenshot the agent published during the run.
   *
   * Unlike the pull-request tool this is available on every run, including a
   * local repository with no review remote. The response carries the stable
   * attachment URL, so the CLI can print something useful back to the agent.
   */
  const publishImageTool = async (req: FastifyRequest, reply: FastifyReply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    // `autopilot image unavailable --reason …` uses the same grant and URL.
    if (typeof body.unavailable === "string") {
      const result = await commands.reportImageUnavailable({
        token: runToken(req.headers as Record<string, unknown>, body),
        reason: body.unavailable,
      });
      return reply.code(toolResultStatus(result)).send(result);
    }
    const result = await commands.attachImage({
      token: runToken(req.headers as Record<string, unknown>, body),
      name: typeof body.name === "string" ? body.name : undefined,
      mimeType: typeof body.mimeType === "string" ? body.mimeType : undefined,
      data: typeof body.data === "string" ? body.data : undefined,
      caption: typeof body.caption === "string" ? body.caption : undefined,
      source: typeof body.source === "string" ? body.source : undefined,
    });
    return reply.code(toolResultStatus(result)).send(result);
  };

  /**
   * A worker renews the forge git credential of its lease's repository. A
   * forge token can expire while the agent works, so the one sealed into the
   * lease may be dead by the time the worker pushes. The answer is sealed to
   * the leased runtime's key and is never logged.
   */
  app.post(FORGE_ACCESS_PATH, async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await commands.forgeAccessForRun(runToken(req.headers as Record<string, unknown>, body));
    if (!result.ok) return reply.code(/token/i.test(result.error) ? 401 : 409).send(result);
    return result;
  });

  /** `autopilot discovery record`: the engineering agent's discovery result, written to the ticket. */
  app.post("/api/agent/tools/discovery", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await commands.recordDiscoveryTool({
      token: runToken(req.headers as Record<string, unknown>, body),
      input: body,
    });
    return reply.code(toolResultStatus(result)).send(result);
  });

  /** `autopilot discovery wait`: the user's answer to the run's access request or choice of approach, while the run holds on it. */
  app.post("/api/agent/tools/discovery/status", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await commands.discoveryAccessStatus({
      token: runToken(req.headers as Record<string, unknown>, body),
      approvalId: body.approvalId,
    });
    return reply.code(toolResultStatus(result)).send(result);
  });

  /** `autopilot status`: an engineering run reads its own workstream's recorded state. */
  app.post("/api/agent/tools/status", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await commands.workstreamStatusTool({ token: runToken(req.headers as Record<string, unknown>, body) });
    return reply.code(toolResultStatus(result)).send(result);
  });

  /** `autopilot repo switch`: an engineering run moves its ticket to another repository of the project. */
  app.post("/api/agent/tools/repo-switch", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await commands.switchRepoTool({
      token: runToken(req.headers as Record<string, unknown>, body),
      input: body,
    });
    return reply.code(toolResultStatus(result)).send(result);
  });

  /** `autopilot playbook set`: an engineering run records how to run, test or screenshot its project. */
  app.post("/api/agent/tools/playbook", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await commands.recordPlaybookTool({
      token: runToken(req.headers as Record<string, unknown>, body),
      input: body,
    });
    return reply.code(toolResultStatus(result)).send(result);
  });

  app.get("/api/agent/tools", async () => ({
    tools: [
      {
        name: "open_pull_request",
        description: "Provide the title and description for the pull request that Autopilot opens when this run finishes.",
        method: "POST",
        endpoint: "/api/agent/tools/open-change",
        input: {
          type: "object",
          required: ["title"],
          properties: {
            title: { type: "string", description: "Concise pull request title." },
            body: { type: "string", description: "What changed and why." },
            draft: { type: "boolean", description: "Open as a draft PR." },
            followUps: {
              type: "array",
              items: { type: "string" },
              description:
                "Optional recommendations beyond this change (not blockers). Shown on the task as Follow-ups.",
            },
            reproduced: {
              type: "string",
              description:
                "When discovery recorded a reproduction: the same reproduction's output after the change. Required then; the description gains its before and after.",
            },
          },
        },
      },
      {
        name: "publish_image",
        description:
          "Publish a screenshot or image produced by this run. It appears in the activity and on the completed task.",
        method: "POST",
        endpoint: "/api/agent/tools/attach-image",
        input: {
          type: "object",
          // Either `data` (an image) or `unavailable` (why none was captured).
          properties: {
            name: { type: "string", description: "File name, e.g. checkout-after.png." },
            mimeType: { type: "string", description: "image/png, image/jpeg, image/gif, image/webp, or image/avif." },
            data: { type: "string", description: "Base64 payload, optionally as a data URL." },
            caption: { type: "string", description: "What this image shows, e.g. 'after' or 'mobile checkout'." },
            unavailable: {
              type: "string",
              description: "Instead of data: why a screenshot of the visual change could not be captured. Reported as missing visual evidence.",
            },
          },
        },
      },
      {
        name: "propose_memory",
        description:
          "Surface one reusable candidate learning for the PM to assess. This never writes durable memory; the PM decides at the end of its session.",
        method: "POST",
        endpoint: "/api/agent/tools/memory-candidate",
        input: {
          type: "object",
          required: ["statement"],
          properties: {
            statement: { type: "string", description: "One concise, reusable project claim. No transcript, ticket text, repository content, code or secret." },
            evidence: { type: "string", description: "What showed this to be true." },
            tags: { type: "array", items: { type: "string" }, description: "Optional retrieval tags." },
          },
        },
      },
      {
        name: "propose_environment_access",
        description:
          "Work out how an external environment's access is managed today, then propose an identity of your own for it. The user approves the exact environment and identity once; read access is then retained for later runs. Never use the user's own login.",
        method: "POST",
        endpoint: "/api/agent/tools/access/propose",
        input: {
          type: "object",
          required: ["environment", "kind", "identity", "setupMode"],
          properties: {
            environment: { type: "string", description: "The environment's name, e.g. 'Org / project / Production'." },
            kind: { type: "string", description: "What it is, in your words (a cloud project, a database, an API)." },
            identity: { type: "string", description: "The agent identity to create in that environment." },
            setupMode: { type: "string", enum: ["pull_request", "manual", "both"], description: "How setup happens: a PR you open, exact steps the user performs, or both." },
            steps: {
              type: "array",
              description: "Exact steps the user still owes. The credential's vault step is added for you.",
              items: { type: "object", properties: { owner: { type: "string" }, text: { type: "string" } } },
            },
            discovery: { type: "string", description: "What you found about how access is managed today." },
          },
        },
      },
      {
        name: "read_environment_access",
        description:
          "Read through a retained, approved grant. The credential is delivered only to this run. If setup is not finished you stop and the user is told the exact remaining step; do not fall back to any other credential.",
        method: "POST",
        endpoint: "/api/agent/tools/access/read",
        input: {
          type: "object",
          properties: {
            grantId: { type: "string" },
            environment: { type: "string", description: "The environment name, when you have no grant id." },
          },
        },
      },
      {
        name: "request_environment_write",
        description:
          "Ask the user to approve one write to an environment. Poll /api/agent/tools/access/write/:id/status until it is approved or declined; call /authorize once immediately before performing the write and /complete afterwards. A declined write is not performed. Every write needs its own approval.",
        method: "POST",
        endpoint: "/api/agent/tools/access/write",
        input: {
          type: "object",
          required: ["target", "operation"],
          properties: {
            grantId: { type: "string" },
            environment: { type: "string" },
            target: { type: "string", description: "What will be changed." },
            operation: { type: "string", description: "Exactly what the write does." },
          },
        },
      },
      {
        name: "record_discovery",
        description:
          "Record what discovery found on an engineering ticket before implementing: what was inspected and what could not be, the risks, and a recommendation (proceed, split, options when approaches differ materially, or blocked on missing access). The agent never splits a ticket or chooses among options itself.",
        method: "POST",
        endpoint: "/api/agent/tools/discovery",
        input: {
          type: "object",
          required: ["recommendation"],
          properties: {
            recommendation: { type: "string", enum: ["proceed", "split", "options", "blocked"] },
            summary: { type: "string", description: "What was found." },
            inspected: { type: "array", items: { type: "string" }, description: "What was inspected." },
            couldNotInspect: { type: "array", items: { type: "string" }, description: "What could not be inspected." },
            risks: { type: "array", items: { type: "string" }, description: "The risks found." },
            missingAccess: { type: "string", description: "For blocked: exactly what access is missing." },
            packages: {
              type: "array",
              description: "For split: at least two work packages and the risk each removes.",
              items: { type: "object", properties: { title: { type: "string" }, risk: { type: "string" } } },
            },
            options: {
              type: "array",
              description:
                "For options: two or more materially different approaches. Each says what it changes, every manual step left for a person, the repositories it touches, its size (small, medium, large), its risk, and the user's constraints it breaks, quoted exactly.",
              items: {
                type: "object",
                properties: {
                  title: { type: "string" },
                  changes: { type: "string" },
                  manualSteps: { type: "array", items: { type: "string" } },
                  repositories: { type: "array", items: { type: "string" } },
                  size: { type: "string", enum: ["small", "medium", "large"] },
                  risk: { type: "string" },
                  violates: { type: "array", items: { type: "string" } },
                },
              },
            },
            reproduction: {
              type: "object",
              description:
                "For a bug: how the failure was observed before the change. Required on a bug ticket unless the record is blocked on the access needed to reproduce it.",
              required: ["how", "command", "observed"],
              properties: {
                how: { type: "string", enum: [...REPRODUCTION_HOWS] },
                target: { type: "string", description: "The investigation target or computer it ran on." },
                command: { type: "string", description: "What was run." },
                observed: { type: "string", description: "The output that shows the failure." },
              },
            },
          },
        },
      },
      {
        name: "record_playbook_entry",
        description:
          "Record how to run, build, test or screenshot the project in its playbook, so every later run starts with it. Marked as recorded by this run until the user changes it.",
        method: "POST",
        endpoint: "/api/agent/tools/playbook",
        input: {
          type: "object",
          required: ["field", "command"],
          properties: {
            field: { type: "string", enum: ["toolchains", "run", "runFake", "runReal", "build", "test", "capture"] },
            command: { type: "string", description: "Run without a shell in the checkout. A capture command contains {out}." },
            note: { type: "string", description: "Caveats, such as what a capture does not show." },
          },
        },
      },
    ],
  }));

  // Environment access: propose an identity, read through a retained grant, ask
  // for one write. Same run token as every other agent tool.
  const accessTool = (op: string) => async (req: FastifyRequest<{ Params: { id?: string } }>, reply: FastifyReply) => {
    const body = { ...((req.body ?? {}) as Record<string, unknown>) };
    if (req.params?.id) body.approvalId = req.params.id;
    const result = await commands.accessTool({ token: runToken(req.headers as Record<string, unknown>, body), op, body });
    return reply.code(toolResultStatus(result)).send(result);
  };
  // `autopilot investigate <op>`: targets, requests, reads, commands and watches.
  app.post("/api/agent/tools/investigate/:op", async (req: FastifyRequest<{ Params: { op: string } }>, reply: FastifyReply) => {
    const body = { ...((req.body ?? {}) as Record<string, unknown>) };
    const result = await commands.investigateTool({ token: runToken(req.headers as Record<string, unknown>, body), op: req.params.op, body });
    return reply.code(toolResultStatus(result)).send(result);
  });

  // `autopilot desktop <op>`: the run's virtual desktop, when the project turned it on.
  app.post("/api/agent/tools/desktop/:op", async (req: FastifyRequest<{ Params: { op: string } }>, reply: FastifyReply) => {
    const body = { ...((req.body ?? {}) as Record<string, unknown>) };
    const result = await commands.desktopTool({ token: runToken(req.headers as Record<string, unknown>, body), op: req.params.op, body });
    return reply.code(toolResultStatus(result)).send(result);
  });

  // Settings › Access: investigation targets and rules, and the run's watching bar.
  const investigations = commands.investigations;
  const answer = (reply: FastifyReply, result: { ok: boolean; error?: string } & Record<string, unknown>) =>
    result.ok ? reply.send(result) : reply.code(400).send({ error: result.error });
  // Like every other settings route: the operator of this install.
  const actor = (_req: FastifyRequest) => "local-user";
  app.get("/api/investigations", async () => investigations.overview());
  app.post("/api/investigations/targets/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply: FastifyReply) =>
    answer(reply, await investigations.setTargetReach(req.params.id, (req.body as Record<string, unknown> | undefined)?.reach, actor(req))),
  );
  app.post("/api/investigations/targets/:id/revoke", async (req: FastifyRequest<{ Params: { id: string } }>, reply: FastifyReply) =>
    answer(reply, await investigations.revokeTarget(req.params.id, actor(req))),
  );
  app.post("/api/investigations/rules", async (req: FastifyRequest, reply: FastifyReply) =>
    answer(reply, await investigations.addRule((req.body ?? {}) as Record<string, unknown>, actor(req))),
  );
  app.post("/api/investigations/rules/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply: FastifyReply) =>
    answer(reply, await investigations.setRuleReach(req.params.id, (req.body as Record<string, unknown> | undefined)?.reach, actor(req))),
  );
  app.post("/api/investigations/rules/:id/revoke", async (req: FastifyRequest<{ Params: { id: string } }>, reply: FastifyReply) =>
    answer(reply, await investigations.revokeRule(req.params.id, actor(req))),
  );
  app.post("/api/investigations/mode", async (req: FastifyRequest, reply: FastifyReply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    return answer(reply, await investigations.setMode(String(body.projectId ?? ""), body.mode, actor(req)));
  });
  app.get("/api/workstreams/:id/investigations/watches", async (req: FastifyRequest<{ Params: { id: string } }>) => ({
    watches: await investigations.activeWatches(req.params.id),
  }));
  app.post("/api/investigations/watches/:id/stop", async (req: FastifyRequest<{ Params: { id: string } }>, reply: FastifyReply) =>
    answer(reply, await investigations.stopWatch(req.params.id, "user")),
  );

  app.post("/api/agent/tools/access/propose", accessTool("propose"));
  app.post("/api/agent/tools/access/read", accessTool("read"));
  app.post("/api/agent/tools/access/write", accessTool("write"));
  app.post("/api/agent/tools/access/write/:id/status", accessTool("write-status"));
  app.post("/api/agent/tools/access/write/:id/authorize", accessTool("write-authorize"));
  app.post("/api/agent/tools/access/write/:id/complete", accessTool("write-complete"));

  app.post(TOOL_APPROVAL_PATH, async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const result = await commands.requestToolApproval({
      token: runToken(req.headers as Record<string, unknown>, body),
      tool: body.tool,
      input: body.input,
    });
    return reply.code(toolResultStatus(result)).send(result);
  });

  app.get(`${TOOL_APPROVAL_PATH}/:id`, async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const result = await commands.toolApprovalStatus({
      token: runToken(req.headers as Record<string, unknown>, {}),
      approvalId: req.params.id,
    });
    return reply.code(toolResultStatus(result)).send(result);
  });

  app.post("/api/agent/tools/open-change", openChangeTool);
  app.post("/api/agent/tools/attach-image", publishImageTool);
  app.post("/api/agent/tools/image", publishImageTool);
  app.post("/api/agent/tools/screenshot", publishImageTool);
  app.post("/api/agent/tools/open-pull-request", openChangeTool);
  app.post("/api/agent/tools/open-pr", openChangeTool);
  app.post("/api/agent/tools/pr", openChangeTool);
  // One dispatcher for clients that model tools as a name + arguments.
  app.post("/api/agent/tools", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const name = String(body.tool ?? body.name ?? "open_pull_request");
    if (["publish_image", "attach_image", "add_image", "screenshot"].includes(name)) {
      return publishImageTool(req, reply);
    }
    if (!["open_pull_request", "open_change", "open_pr", "create_pull_request"].includes(name)) {
      return reply.code(400).send({ ok: false, error: `Unknown tool: ${name}` });
    }
    const outcome = await requestOpenChange(req.headers as Record<string, unknown>, body);
    return reply.code(outcome.status).send(outcome.payload);
  });

  /**
   * The Rust server (apps/server/src/routes/commands.rs) owns this route: it
   * runs the command types it has ported and forwards every other one here,
   * unchanged. This handler is the reference for the ported ones
   * (tests/parity.rs compares them) and still runs the rest.
   */
  app.post("/api/commands", async (req: FastifyRequest<{ Body: { type: string; payload: unknown } }>, reply) => {
    const key = (req.headers["x-idempotency-key"] as string | undefined)?.trim();
    if (key) {
      const existing = await db.one<Row>(`select response from command_log where idempotency_key = $1`, [key]);
      if (existing) return existing.response;
    }

    let command;
    try {
      command = parseCommand(req.body);
    } catch (err) {
      return reply.code(400).send({ ok: false, error: commandParseError(err) });
    }

    const result = await commands.execute(command, "local-user");
    if (key && result.ok) {
      await db.rows(
        `insert into command_log (idempotency_key, command, response) values ($1,$2,$3::jsonb)
         on conflict (idempotency_key) do nothing`,
        [key, command.type, JSON.stringify(result)],
      );
    }
    if (!result.ok) return reply.code(400).send(result);
    return result;
  });

  app.get("/api/debug/leases", async () => {
    const rows = await db.rows<Row>(`select * from leases order by created_at desc limit 50`);
    return rows.map((r) => ({ ...r, expires_at: toIso(r.expires_at), created_at: toIso(r.created_at) }));
  });

  /**
   * One run with its recovery checkpoint and event log. This is the evidence a
   * restart or a lost lease left behind: the interruption and the resume are
   * rows on the same run, in order, each with its own timestamp.
   */
  app.get("/api/debug/runs/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const run = await db.one<Row>(`select * from runs where id = $1`, [req.params.id]);
    if (!run) return reply.code(404).send({ ok: false, error: "Unknown run" });
    const checkpoint = await db.one<Row>(`select * from run_checkpoints where run_id = $1`, [req.params.id]);
    const events = await db.rows<Row>(
      `select seq, type, payload, actor_id as "actorId", created_at as "createdAt"
         from events where run_id = $1 order by seq asc`,
      [req.params.id],
    );
    const worktrees = await db.rows<Row>(
      `select id, path, branch, base_ref, status, created_at as "createdAt" from worktrees where run_id = $1 order by created_at asc`,
      [req.params.id],
    );
    const workstream = await db.one<Row>(
      `select w.id, w.pr_url, w.pr_number, w.pr_provider,
              (select count(*)::int from runs x where x.workstream_id = w.id) as run_count,
              (select count(*)::int from runs x where x.task_id = $2) as task_run_count
         from workstreams w where w.id = $1`,
      [run.workstream_id, run.task_id],
    );
    return {
      run: { ...run, started_at: toIso(run.started_at), finished_at: toIso(run.finished_at), created_at: toIso(run.created_at) },
      worktrees: worktrees.map((row) => ({ ...row, createdAt: toIso(row.createdAt) })),
      workstream: workstream
        ? {
            ...workstream,
            pr_url: workstream.pr_url ?? null,
          }
        : null,
      checkpoint: checkpoint
        ? {
            ...checkpoint,
            last_interrupted_at: toIso(checkpoint.last_interrupted_at),
            last_resumed_at: toIso(checkpoint.last_resumed_at),
            updated_at: toIso(checkpoint.updated_at),
          }
        : null,
      events: events.map((event) => ({ ...event, seq: Number(event.seq), createdAt: toIso(event.createdAt) })),
    };
  });

  /**
   * The control plane's own memory, for answering "why is Autopilot using so
   * much?" with a number instead of a guess. `busListeners` catches a leaked
   * SSE connection: every open event stream owns one listener, so a count that
   * keeps climbing while no tab is open is the signal.
   */
  app.get("/api/debug/memory", async () => {
    const usage = process.memoryUsage();
    return {
      ...usage,
      uptimeSeconds: Math.round(process.uptime()),
      busListeners: store.bus.listenerCount("message"),
    };
  });

  app.get("/api/debug/projection/:id", async (req: FastifyRequest<{ Params: { id: string } }>) => {
    const events = await store.forWorkstream(req.params.id, 0);
    return { workstream: await loadWorkstreamView(db, req.params.id), eventCount: events.length };
  });
}
