import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { parseCommand } from "@autopilot/contracts";
import type { Db } from "./db";
import { toIso } from "./db";
import type { AppUpdater } from "./domain/app-update";
import { loadAppSettings, resolveUpdateAction } from "./domain/app-settings";
import type { CommandService } from "./domain/commands";
import type { RepoManager } from "./domain/repo-manager";
import type { EventStore, StreamMessage } from "./domain/store";
import { detectProviders, parseRepoSlug, providerForRemote } from "./domain/providers";
import { listHarnessViews, loadSnapshot, loadWorkstreamView, listRuntimeViews } from "./domain/views";

type Row = Record<string, any>;

interface Deps {
  db: Db;
  store: EventStore;
  commands: CommandService;
  repos: RepoManager;
  updates: AppUpdater;
}

function sseWrite(reply: FastifyReply, payload: string) {
  reply.raw.write(payload);
}

export function registerRoutes(app: FastifyInstance, deps: Deps) {
  const { db, store, commands, repos, updates } = deps;

  app.get("/api/health", async () => ({ ok: true, now: new Date().toISOString() }));

  app.get("/api/version", async () => updates.snapshot());

  const countActiveRuns = async () => {
    const row = await db.one<Row>(
      `select count(*)::int as n from runs where status in ('queued','leased','running')`,
    );
    return Number(row?.n ?? 0);
  };

  app.get("/api/settings", async () => loadAppSettings(db));

  const saveSettings = async (body: unknown, reply: FastifyReply) => {
    let command;
    try {
      command = parseCommand({ type: "app.settings.update", payload: body ?? {} });
    } catch (err) {
      return reply.code(400).send({ ok: false, error: err instanceof Error ? err.message : String(err) });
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
    let activeRuns = await countActiveRuns();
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
        activeRuns = await countActiveRuns();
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

  app.get("/api/snapshot", async () => loadSnapshot(db));

  app.get("/api/runtimes", async () => ({ runtimes: await listRuntimeViews(db) }));

  // Harnesses are detected on each runtime and overlaid onto the platform's
  // catalogue, so "not installed" is a first-class state rather than a 404.
  app.get("/api/harnesses", async () => ({ harnesses: await listHarnessViews(db) }));

  // Where changes can go: GitHub, GitLab, or the local mirror. Absence of
  // credentials is reported, not hidden, so the UI can explain itself.
  app.get(
    "/api/providers",
    async (req: FastifyRequest<{ Querystring: { refresh?: string } }>) => ({
      providers: await detectProviders(req.query.refresh === "1"),
    }),
  );

  app.get("/api/workstreams/:id", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const view = await loadWorkstreamView(db, req.params.id);
    if (!view) return reply.code(404).send({ error: "not found" });
    return view;
  });

  /**
   * Live change-request state. Mergeability is provider state, not event state,
   * so it is read on demand instead of being projected from the log. A failure
   * here is reported verbatim; it must never be mistaken for "mergeable".
   */
  app.get("/api/workstreams/:id/change", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const ws = await db.one<Row>(`select * from workstreams where id = $1`, [req.params.id]);
    if (!ws) return reply.code(404).send({ error: "not found" });
    if (!ws.pr_url && ws.pr_number == null) return reply.code(404).send({ error: "no change request linked" });

    const repo = ws.repo_id ? await db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]) : null;
    if (!repo) return reply.code(404).send({ error: "unknown repository" });

    const match = /(?:pulls|merge_requests)\/(\d+)/.exec(String(ws.pr_url ?? ""));
    const number = ws.pr_number != null ? Number(ws.pr_number) : match?.[1] ? Number(match[1]) : null;
    if (!number || !Number.isFinite(number)) {
      return reply.code(400).send({ error: "The change request number is missing; re-open the change request." });
    }

    const provider = await providerForRemote(repo.remote_url ?? null, ws.pr_provider ?? repo.provider ?? null);
    const status = await provider.detect();
    if (!status.available) {
      return reply.code(400).send({ error: `${provider.label} is unavailable: ${status.detail}` });
    }
    if (!status.capabilities.changeRequests) {
      return reply.code(400).send({ error: `${provider.label} does not support change requests` });
    }

    try {
      const change = await provider.getChangeRequest(
        { slug: parseRepoSlug(repo.remote_url ?? null) ?? repo.name, remoteUrl: repo.remote_url ?? null },
        number,
      );
      return { change };
    } catch (err) {
      return reply.code(502).send({ error: err instanceof Error ? err.message : String(err) });
    }
  });

  app.get(
    "/api/workstreams/:id/events",
    async (
      req: FastifyRequest<{ Params: { id: string }; Querystring: { after?: string; limit?: string } }>,
    ) => {
      const after = Number(req.query.after ?? 0) || 0;
      const requested = Number(req.query.limit ?? 2000);
      const limit = Number.isFinite(requested) ? Math.min(2000, Math.max(1, Math.trunc(requested))) : 2000;
      return { events: await store.forWorkstream(req.params.id, after, limit) };
    },
  );

  app.get("/api/runs/:id/diff", async (req: FastifyRequest<{ Params: { id: string } }>, reply) => {
    const run = await db.one<Row>(`select * from runs where id = $1`, [req.params.id]);
    if (!run) return reply.code(404).send({ error: "unknown run" });
    const ws = await db.one<Row>(`select * from workstreams where id = $1`, [run.workstream_id]);
    if (!ws?.repo_id) return { patch: "", files: 0, additions: 0, deletions: 0, commits: [], note: "no repository" };
    const repo = await db.one<Row>(`select * from repos where id = $1`, [ws.repo_id]);
    if (!repo) return { patch: "", files: 0, additions: 0, deletions: 0, commits: [], note: "no repository" };

    const base = run.base_sha ?? ws.base_branch;
    const head = run.branch ?? ws.branch;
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
      if (msg.kind === "event") {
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
        const backlog = await store.since(cursor, 1000);
        if (closed) return;
        for (const event of backlog) {
          sendEvent(event.seq, JSON.stringify({ kind: "event", seq: event.seq, event }));
          cursor = event.seq;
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
      if (msg.kind === "event") {
        if (msg.seq <= cursor) continue;
        cursor = msg.seq;
        sendEvent(msg.seq, JSON.stringify(msg));
      } else {
        sseWrite(reply, `data: ${JSON.stringify(msg)}\n\n`);
      }
    }
    pending.length = 0;
  });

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
      return reply.code(400).send({ ok: false, error: err instanceof Error ? err.message : String(err) });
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

  app.get("/api/debug/projection/:id", async (req: FastifyRequest<{ Params: { id: string } }>) => {
    const events = await store.forWorkstream(req.params.id, 0);
    return { workstream: await loadWorkstreamView(db, req.params.id), eventCount: events.length };
  });
}
