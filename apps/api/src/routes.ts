import { existsSync } from "node:fs";
import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { workstreamDesktop, type DesktopHub, type ViewerRequest } from "./domain/virtual-desktop";
import { changeRequestNumber, parseCommand } from "@autopilot/contracts";
import type { Db } from "./db";
import type { ChangeRequestSync } from "./domain/change-sync";
import type { CommandService } from "./domain/commands";
import type { EnvironmentService } from "./domain/environments";
import { loadConductorImportStatus } from "./domain/conductor";
import type { WorkerHub } from "./domain/worker-hub";
import { MCP_OAUTH_CALLBACK_PATH, callbackPage, finishMcpOAuth } from "./domain/mcp-oauth";
import type { RepoManager } from "./domain/repo-manager";
import type { EventStore, StreamMessage } from "./domain/store";
import type { TerminalManager } from "./domain/terminals";
import { comparisonDiff, FORGE_ACCESS_PATH } from "./domain/forge-workspace";
import { detectProviders, providerForRemote, repositoryOwners, type BranchComparison } from "./domain/providers";
import { RepositoryCi } from "./domain/repository-ci";
import {
  loadSnapshot,
  parseStoredChange,
} from "./domain/views";

type Row = Record<string, any>;

interface Deps {
  db: Db;
  store: EventStore;
  commands: CommandService;
  repos: RepoManager;
  changes: ChangeRequestSync;
  terminals: TerminalManager;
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
  const { db, store, commands, repos, changes, terminals, hub, environments } = deps;
  const repositoryCi = deps.repositoryCi ?? new RepositoryCi(db);

  app.get("/api/health", async () => ({ ok: true, now: new Date().toISOString() }));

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
    store.publish({ kind: "projects" });
    return reply
      .code(result.ok ? 200 : 400)
      .header("cache-control", "no-store")
      .type("text/html; charset=utf-8")
      .send(callbackPage(result));
  });

  app.get("/api/forges/repository-owners", async () => repositoryOwners());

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

  // Conductor's catalog is read on demand, never cached across process starts:
  // the user can keep working in Conductor while Autopilot is open.
  app.get("/api/import/conductor", async () => loadConductorImportStatus(db));



  // Where changes can go: GitHub, GitLab, or the local mirror. Absence of
  // credentials is reported, not hidden, so the UI can explain itself.
  app.get(
    "/api/providers",
    async (req: FastifyRequest<{ Querystring: { refresh?: string } }>) => ({
      providers: await detectProviders(req.query.refresh === "1"),
    }),
  );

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
        `select w.id, w.repo_id, w.branch, w.base_branch,
                r.mirror_path, r.remote_url, r.default_branch
           from workstreams w left join repos r on r.id = w.repo_id where w.id = $1`,
        [req.params.id],
      );
      if (!ws) return reply.code(404).send({ error: "not found" });
      const body = req.body as { name?: string; cols?: number; rows?: number } | undefined;
      const name = body && typeof body.name === "string" ? body.name : undefined;
      const cols = body && typeof body.cols === "number" && Number.isFinite(body.cols) ? body.cols : undefined;
      const rows = body && typeof body.rows === "number" && Number.isFinite(body.rows) ? body.rows : undefined;
      try {
        // A workstream that ran on another computer, or whose checkout was
        // released, has no checkout here: Autopilot makes one from its branch.
        if (ws.repo_id && ws.mirror_path) {
          await repos.ensureHomeCheckout(
            req.params.id,
            String(ws.repo_id),
            String(ws.mirror_path),
            ws.remote_url ? String(ws.remote_url) : null,
            String(ws.branch),
            String(ws.base_branch || ws.default_branch || "main"),
          );
        }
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

  /** Restoring one (`/unarchive`) is the Rust server's. */
  app.post("/api/workstreams/:id/archive", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const result = await commands.execute({ type: "workstream.archive", payload: { workstreamId: req.params.id } }, "local-user");
    if (!result.ok) return reply.code(400).send(result);
    return result;
  });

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

  // `autopilot investigate <op>`: targets, requests, reads, commands and watches.
  // `status` is the Rust server's (apps/server/src/routes/agent_tools.rs), with
  // the other run-scoped tools that only read and write rows.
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

  // The user's viewer of a workstream's kept virtual desktop: state, open (resume), screen, input, suspend.
  const desktopHub = hub as unknown as DesktopHub;
  const viewer = (op: ViewerRequest) => async (req: FastifyRequest<{ Params: { id: string } }>, reply: FastifyReply) => {
    const result = await workstreamDesktop(db, desktopHub, req.params.id, op, (req.body ?? {}) as Record<string, unknown>);
    if (!result.ok) return reply.code(result.status).send({ error: result.error });
    if ("frame" in result) return reply.header("cache-control", "no-store").type("image/png").send(result.frame);
    return { state: result.state, detail: result.detail };
  };
  app.get("/api/workstreams/:id/desktop", viewer("state"));
  app.post("/api/workstreams/:id/desktop/resume", viewer("resume"));
  app.post("/api/workstreams/:id/desktop/suspend", viewer("suspend"));
  app.post("/api/workstreams/:id/desktop/input", viewer("input"));
  app.get("/api/workstreams/:id/desktop/frame", viewer("frame"));

  // The run's watching bar: a watch lives in the connection to the worker that
  // runs it. Settings › Access (targets, rules, modes) is the Rust server's
  // (apps/server/src/routes/investigations.rs).
  const investigations = commands.investigations;
  const answer = (reply: FastifyReply, result: { ok: boolean; error?: string } & Record<string, unknown>) =>
    result.ok ? reply.send(result) : reply.code(400).send({ error: result.error });
  app.get("/api/workstreams/:id/investigations/watches", async (req: FastifyRequest<{ Params: { id: string } }>) => ({
    watches: await investigations.activeWatches(req.params.id),
  }));
  app.post("/api/investigations/watches/:id/stop", async (req: FastifyRequest<{ Params: { id: string } }>, reply: FastifyReply) =>
    answer(reply, await investigations.stopWatch(req.params.id, "user")),
  );

  app.post("/api/agent/tools/open-change", openChangeTool);
  app.post("/api/agent/tools/open-pull-request", openChangeTool);
  app.post("/api/agent/tools/open-pr", openChangeTool);
  app.post("/api/agent/tools/pr", openChangeTool);
  // One dispatcher for clients that model tools as a name + arguments. The
  // Rust server owns it and forwards only the pull-request names here.
  app.post("/api/agent/tools", async (req, reply) => {
    const body = (req.body ?? {}) as Record<string, unknown>;
    const name = String(body.tool ?? body.name ?? "open_pull_request");
    if (!["open_pull_request", "open_change", "open_pr", "create_pull_request"].includes(name)) {
      return reply.code(400).send({ ok: false, error: `Unknown tool: ${name}` });
    }
    const outcome = await requestOpenChange(req.headers as Record<string, unknown>, body);
    return reply.code(outcome.status).send(outcome.payload);
  });

  /**
   * The Rust server (apps/server/src/routes/commands.rs) owns this route: it
   * runs the command types it has ported and forwards every other one here,
   * unchanged. Their idempotency keys share one `command_log`, so a key either
   * side recorded replays on the other (tests/parity.rs).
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
}
