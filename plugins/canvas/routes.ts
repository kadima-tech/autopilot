import type { FastifyInstance, FastifyReply, FastifyRequest, InjectOptions } from "fastify";
import { z } from "zod";
import type { Db } from "../../apps/api/src/db";
import { AGENT_TITLE } from "./agent";
import { CanvasError, roomStamp, type CanvasDoc, type CanvasVersion } from "./canvas";
import { DESIGN_TOKENS } from "./design";
import { StaleChangeError, type CanvasStore } from "./store";

type Params = { projectId: string };

const OpsBody = z.object({ ops: z.unknown(), title: z.string().max(200).optional(), draft: z.boolean().optional() });
const RestoreBody = z.object({ revision: z.number().int().min(0), title: z.string().max(200).optional() });

/** Rooms as the app shows them: each with its stamp ("App", or the direction's letter). */
function stamped<T extends Pick<CanvasDoc, "rooms">>(doc: T): T {
  return { ...doc, rooms: doc.rooms.map((room) => ({ ...room, stamp: roomStamp(doc.rooms, room) })) };
}

/** A version as the app compares it: HTML and image bodies are left out (the kind says what was there). */
function compact(version: CanvasVersion): CanvasVersion {
  return { ...version, frames: version.frames.map((frame) => ({ ...frame, html: "", image: "" })) };
}

/**
 * The canvas's routes. Writes are refused with the canvas's own sentence; a
 * stale pending change is a 409 so the app can offer a refresh.
 */
export function registerCanvasRoutes(app: FastifyInstance, db: Db, store: () => CanvasStore) {
  const respond = async (reply: FastifyReply, work: () => Promise<unknown>) => {
    try {
      return await work();
    } catch (err) {
      const error = err instanceof z.ZodError ? `The change is not valid: ${err.issues[0]?.message ?? err.message}` : err instanceof Error ? err.message : String(err);
      const status = err instanceof StaleChangeError ? 409 : err instanceof CanvasError || err instanceof z.ZodError ? 400 : /not found/i.test(error) ? 404 : 500;
      return reply.code(status).send({ ok: false, error });
    }
  };
  const project = async (projectId: string) => {
    const row = await db.one<{ id: string; name: string }>(`select id,name from projects where id=$1`, [projectId]);
    if (!row) throw new Error("Project not found");
    return row;
  };
  /** Call another control-plane route as the caller, so the core's own rules and auth apply. */
  const call = async (req: FastifyRequest, options: { method: "GET" | "POST"; url: string; payload?: unknown }) => {
    const { "content-length": _length, "content-type": _type, ...headers } = req.headers;
    const response = await app.inject({ ...options, headers } as InjectOptions);
    const body = response.json() as Record<string, any>;
    if (response.statusCode >= 400 || body?.ok === false) throw new CanvasError(String(body?.error ?? `The request failed (HTTP ${response.statusCode}).`));
    return body;
  };

  app.get<{ Params: Params }>("/api/canvas/:projectId", (req, reply) =>
    respond(reply, async () => {
      await project(req.params.projectId);
      const canvas = await store().read(req.params.projectId);
      const preview = await store().preview(canvas);
      return {
        canvas: stamped(canvas),
        preview: preview && stamped(preview),
        history: await store().history(req.params.projectId),
        links: await store().links(req.params.projectId),
        tokens: DESIGN_TOKENS,
      };
    }),
  );

  app.get<{ Params: Params & { revision: string } }>("/api/canvas/:projectId/versions/:revision", (req, reply) =>
    respond(reply, async () => {
      const version = await store().version(req.params.projectId, Number(req.params.revision));
      if (!version) throw new Error("Version not found");
      return { version: stamped(compact(version)) };
    }),
  );

  app.post<{ Params: Params }>("/api/canvas/:projectId/ops", (req, reply) =>
    respond(reply, async () => {
      await project(req.params.projectId);
      const body = OpsBody.parse(req.body ?? {});
      const outcome = await store().apply(req.params.projectId, body.ops, "user", body.title, body.draft);
      return { ok: true, canvas: outcome.canvas };
    }),
  );

  app.post<{ Params: Params }>("/api/canvas/:projectId/restore", (req, reply) =>
    respond(reply, async () => {
      const body = RestoreBody.parse(req.body ?? {});
      return { ok: true, canvas: await store().restore(req.params.projectId, body.revision, body.title) };
    }),
  );

  app.post<{ Params: Params & { decision: string } }>("/api/canvas/:projectId/pending/:decision", (req, reply) =>
    respond(reply, async () => {
      const decision = z.enum(["accept", "dismiss", "refresh"]).parse(req.params.decision);
      return { ok: true, canvas: await store().decide(req.params.projectId, decision) };
    }),
  );

  /**
   * The canvas's design agent: the project's canvas conversation, opened the
   * first time and reused after. It is not a PM breakout and never an
   * engineering run; its messages go through the chat routes like any chat's.
   */
  app.post<{ Params: Params }>("/api/canvas/:projectId/agent", (req, reply) =>
    respond(reply, async () => {
      const { id: projectId } = await project(req.params.projectId);
      const opened = await call(req, {
        method: "POST",
        url: `/api/projects/${encodeURIComponent(projectId)}/planning/canvas`,
        payload: { title: AGENT_TITLE },
      });
      const conversationId = String(opened.conversation?.id ?? "");
      if (!conversationId) throw new CanvasError("The design agent's conversation could not be opened.");
      if ((await store().links(projectId)).conversationId !== conversationId) await store().setLinks(projectId, { conversationId });
      return { ok: true, conversationId };
    }),
  );
}
