import type { FastifyInstance, FastifyReply, FastifyRequest, InjectOptions } from "fastify";
import { z } from "zod";
import type { Db } from "../../apps/plugin-host/src/db";
import { projectWorkflow } from "@autopilot/contracts";
import { approvedDesignReachesEngineering } from "../../apps/plugin-host/src/domain/design-handoff";
import { approveDesignProposal } from "../../apps/plugin-host/src/domain/design-review";
import { workflowContainers } from "../../apps/plugin-host/src/domain/workflow-dispatch";
import { AGENT_TITLE, PLUGIN_ID, type CanvasTarget, type CanvasTargetResolver } from "./agent";
import { CanvasError, roomStamp, type CanvasDoc, type CanvasVersion } from "./canvas";
import { DESIGN_TOKENS } from "./design";
import { StaleChangeError, type CanvasLinks, type CanvasStore } from "./store";
import { APPROVED_CLOSED, appFrames, handoffBlocked, proposalKey, proposalSpec, roundsOf, ticketCanvasKey, ticketHints, ticketView, type CanvasTicket } from "./tickets";

type Params = { projectId: string };

const OpsBody = z.object({ ops: z.unknown(), title: z.string().max(200).optional(), draft: z.boolean().optional() });
const RestoreBody = z.object({ revision: z.number().int().min(0), title: z.string().max(200).optional() });
const PickupBody = z.object({ view: z.string().trim().min(1).max(64).nullable().optional() });
const ChooseBody = z.object({ frame: z.string().trim().min(1).max(64).nullable() });

type TicketParams = Params & { ticketId: string };

/** The design sub-agent conversation's title for a ticket. */
export function ticketAgentTitle(title: string): string {
  return `Design: ${title}`.slice(0, 160);
}

/** Open design tickets: not done or cancelled. */
const OPEN_TICKETS = `t.kind='design' and t.status not in ('done','cancelled')`;

interface TicketRow {
  id: string;
  title: string;
  status: string;
  feature: string | null;
  context: unknown;
  conversation_id: string | null;
}

const TICKET_ROWS = `select t.id,t.title,t.status,f.title as feature,
    (select r.context from design_reviews r where r.project_task_id=t.id order by r.updated_at desc limit 1) as context,
    (select pc.id from planning_conversations pc where pc.kind='canvas' and pc.design_task_id=t.id) as conversation_id
  from project_tasks t left join project_tasks f on f.id=t.design_for_task_id`;

/** What a ticket's design context names, for finding the screens it affects on the app canvas. */
function hints(row: TicketRow): string[] {
  return ticketHints(row.context, String(row.title), row.feature);
}

/**
 * Which canvas a canvas agent's tool call works on: a design ticket's
 * isolated canvas when its conversation is that ticket's sub-agent, else the
 * project's canvas.
 */
export function canvasTarget(db: Db): CanvasTargetResolver {
  return async (context): Promise<CanvasTarget> => {
    if (!context.conversationId) return { key: context.projectId, ticket: null };
    const row = await db.one<TicketRow>(
      `${TICKET_ROWS} join planning_conversations pc on pc.design_task_id=t.id
        where pc.id=$1 and pc.kind='canvas' and pc.project_id=$2`,
      [context.conversationId, context.projectId],
    );
    return row
      ? { key: ticketCanvasKey(context.projectId, String(row.id)), ticket: { id: String(row.id), title: String(row.title), hints: hints(row) } }
      : { key: context.projectId, ticket: null };
  };
}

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
export function registerCanvasRoutes(app: FastifyInstance, db: Db, store: () => CanvasStore, boardChanged: () => void = () => {}) {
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
  /**
   * The project's design agent conversation, read from the core every time.
   * Only the canvas-kind conversation counts: a conversation the agent once
   * ran in under another kind (it began as a PM breakout) is not opened as
   * the canvas chat, where its history and harness choice could not load.
   */
  const links = async (projectId: string): Promise<CanvasLinks> => {
    const row = await db.one<{ id: string }>(`select id from planning_conversations where project_id=$1 and kind='canvas' and design_task_id is null`, [projectId]);
    return { conversationId: row ? String(row.id) : null };
  };
  /** Call another control-plane route as the caller, so the core's own rules and auth apply. */
  const call = async (req: FastifyRequest, options: { method: "GET" | "POST"; url: string; payload?: unknown }) => {
    const { "content-length": _length, "content-type": _type, ...headers } = req.headers;
    const response = await app.inject({ ...options, headers } as InjectOptions);
    const body = response.json() as Record<string, any>;
    if (response.statusCode >= 400 || body?.ok === false) throw new CanvasError(String(body?.error ?? `The request failed (HTTP ${response.statusCode}).`));
    return body;
  };

  /** A design ticket as the view lists it, against the project's canvas. */
  const ticketOf = async (projectId: string, row: TicketRow, canvas: CanvasDoc): Promise<CanvasTicket> => {
    const key = ticketCanvasKey(projectId, String(row.id));
    const link = await store().link(key);
    const view = ticketView(appFrames(canvas), link, hints(row));
    const rounds = link ? roundsOf(await store().read(key)) : [];
    return {
      id: String(row.id),
      title: String(row.title),
      status: String(row.status),
      feature: String(row.feature ?? ""),
      view: view?.id ?? null,
      viewName: view?.name ?? "",
      picked: Boolean(link),
      rounds: rounds.length,
      proposals: rounds.reduce((sum, round) => sum + round.proposals.length, 0),
      chosen: link?.chosen ?? null,
      approved: link?.approved ?? null,
      conversationId: row.conversation_id ? String(row.conversation_id) : null,
    };
  };
  const tickets = async (projectId: string, canvas: CanvasDoc) => {
    const rows = await db.rows<TicketRow>(`${TICKET_ROWS} where t.project_id=$1 and ${OPEN_TICKETS} order by t.sort_order,t.id`, [projectId]);
    return Promise.all(rows.map((row) => ticketOf(projectId, row, canvas)));
  };
  const ticket = async (projectId: string, ticketId: string) => {
    const row = await db.one<TicketRow>(`${TICKET_ROWS} where t.project_id=$1 and t.id=$2 and t.kind='design'`, [projectId, ticketId]);
    if (!row) throw new Error("Design ticket not found");
    return row;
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
        links: await links(req.params.projectId),
        tokens: DESIGN_TOKENS,
        tickets: await tickets(req.params.projectId, canvas),
      };
    }),
  );

  /** A design ticket's isolated canvas: its rounds of proposals, the ticket and its sub-agent's conversation. */
  app.get<{ Params: TicketParams }>("/api/canvas/:projectId/tickets/:ticketId", (req, reply) =>
    respond(reply, async () => {
      const { projectId, ticketId } = req.params;
      await project(projectId);
      const row = await ticket(projectId, ticketId);
      const canvas = await store().read(projectId);
      return {
        ticket: await ticketOf(projectId, row, canvas),
        canvas: stamped(await store().read(ticketCanvasKey(projectId, ticketId))),
        tokens: DESIGN_TOKENS,
      };
    }),
  );

  /**
   * Pick a design ticket up from the canvas, for a view of the app room when
   * one is given: it gets its isolated canvas and its design sub-agent's
   * conversation. Picking it up again keeps both and may change the view.
   */
  app.post<{ Params: TicketParams }>("/api/canvas/:projectId/tickets/:ticketId/pickup", (req, reply) =>
    respond(reply, async () => {
      const { projectId, ticketId } = req.params;
      await project(projectId);
      const row = await ticket(projectId, ticketId);
      const body = PickupBody.parse(req.body ?? {});
      if (body.view) {
        const canvas = await store().read(projectId);
        if (!appFrames(canvas).some((frame) => frame.id === body.view)) throw new CanvasError("Pick the ticket up for a view in the app room.");
      }
      const opened = await call(req, {
        method: "POST",
        url: `/api/projects/${encodeURIComponent(projectId)}/planning/canvas`,
        payload: { title: ticketAgentTitle(String(row.title)), designTaskId: ticketId },
      });
      const conversationId = String(opened.conversation?.id ?? "");
      if (!conversationId) throw new CanvasError("The design ticket's agent conversation could not be opened.");
      const key = ticketCanvasKey(projectId, ticketId);
      const before = await store().link(key);
      await store().setLink(key, body.view === undefined ? {} : { view: body.view });
      return { ok: true, conversationId, firstPickup: !before };
    }),
  );

  /**
   * Reset a design ticket's proposals to zero so its design agent starts over
   * from the brief: a turn still running is stopped, the sub-agent gets a
   * fresh conversation (no earlier session or transcript carries over), and
   * the isolated canvas is emptied as a new version with nothing chosen. The
   * brief, the view it was picked up for and every other canvas are kept.
   * The client then asks the new conversation for round 1.
   */
  app.post<{ Params: TicketParams }>("/api/canvas/:projectId/tickets/:ticketId/reset", (req, reply) =>
    respond(reply, async () => {
      const { projectId, ticketId } = req.params;
      await project(projectId);
      const row = await ticket(projectId, ticketId);
      const key = ticketCanvasKey(projectId, ticketId);
      const link = await store().link(key);
      if (!link) throw new CanvasError("Pick the ticket up before resetting its proposals.");
      if (link.approved) throw new CanvasError(APPROVED_CLOSED);
      if (row.conversation_id) await call(req, { method: "POST", url: `/api/planning/conversations/${encodeURIComponent(String(row.conversation_id))}/stop` });
      const opened = await call(req, {
        method: "POST",
        url: `/api/projects/${encodeURIComponent(projectId)}/planning/canvas`,
        payload: { title: ticketAgentTitle(String(row.title)), designTaskId: ticketId, fresh: true },
      });
      const conversationId = String(opened.conversation?.id ?? "");
      if (!conversationId) throw new CanvasError("The design ticket's agent conversation could not be opened.");
      return { ok: true, conversationId, canvas: stamped(await store().resetTicket(key)) };
    }),
  );

  /** The user's edits on a ticket's isolated canvas: the same operations, which never reach the app. */
  app.post<{ Params: TicketParams }>("/api/canvas/:projectId/tickets/:ticketId/ops", (req, reply) =>
    respond(reply, async () => {
      const { projectId, ticketId } = req.params;
      await ticket(projectId, ticketId);
      const key = ticketCanvasKey(projectId, ticketId);
      if (!(await store().link(key))) throw new CanvasError("Pick the ticket up before editing its canvas.");
      const body = OpsBody.parse(req.body ?? {});
      const outcome = await store().apply(key, body.ops, "user", body.title, false, true);
      return { ok: true, canvas: outcome.canvas };
    }),
  );

  /** Choose a proposal on a ticket's isolated canvas (or clear the choice); approving it is the next step. */
  app.post<{ Params: TicketParams }>("/api/canvas/:projectId/tickets/:ticketId/choose", (req, reply) =>
    respond(reply, async () => {
      const { projectId, ticketId } = req.params;
      await ticket(projectId, ticketId);
      const body = ChooseBody.parse(req.body ?? {});
      const key = ticketCanvasKey(projectId, ticketId);
      const link = await store().link(key);
      if (!link) throw new CanvasError("Pick the ticket up before choosing a proposal.");
      if (link.approved) throw new CanvasError(APPROVED_CLOSED);
      if (body.frame && !(await store().read(key)).frames.some((frame) => proposalKey(frame) === body.frame)) throw new CanvasError("That proposal is not on the ticket's canvas.");
      return { ok: true, link: await store().setLink(key, { chosen: body.frame }) };
    }),
  );

  /**
   * Approve the chosen proposal and hand it to engineering. It is refused,
   * with what to change, when the project's workflow does not carry an
   * approved design from the Canvas node to engineering, or when the design
   * gate refuses it; nothing is written then and the user can approve again.
   * Approved, the proposal is the design ticket's pinned spec on its feature
   * ticket and the ticket is done.
   */
  app.post<{ Params: TicketParams }>("/api/canvas/:projectId/tickets/:ticketId/approve", (req, reply) =>
    respond(reply, async () => {
      const { projectId, ticketId } = req.params;
      await project(projectId);
      const row = await ticket(projectId, ticketId);
      const key = ticketCanvasKey(projectId, ticketId);
      const link = await store().link(key);
      if (!link) throw new CanvasError("Pick the ticket up before approving a proposal.");
      if (link.approved) throw new CanvasError(APPROVED_CLOSED);
      if (!link.chosen) throw new CanvasError("Choose a proposal before approving it.");
      const canvas = await store().read(key);
      const round = roundsOf(canvas).find((entry) => entry.proposals.some((proposal) => proposal.key === link.chosen));
      const unit = round?.proposals.find((proposal) => proposal.key === link.chosen);
      if (!unit || !round) throw new CanvasError("The chosen proposal is no longer on the ticket's canvas. Choose another one, then approve it.");
      const configured = await db.one<{ configuration: unknown }>(`select configuration from projects where id=$1`, [projectId]);
      const { workflow } = projectWorkflow(configured?.configuration);
      const containers = await workflowContainers(db);
      const blocked = handoffBlocked(workflow.nodes, PLUGIN_ID, (node) => approvedDesignReachesEngineering(workflow, node, containers));
      if (blocked) throw new CanvasError(blocked);
      const label = `P${round.proposals.indexOf(unit) + 1} · r${round.number}`;
      const name = unit.frames.map((frame) => frame.name).join(" + ");
      const approved = await approveDesignProposal(db, {
        designTaskId: ticketId,
        artifact: proposalSpec(unit.frames, String(row.title), label),
        note: `Approved ${label} (${name}) on the design ticket's canvas.`,
      });
      if (!approved.ok) throw new CanvasError(approved.error ?? "The proposal could not be approved.");
      await store().setLink(key, { approved: unit.key });
      boardChanged();
      return { ok: true, ticket: await ticketOf(projectId, row, await store().read(projectId)) };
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
      return { ok: true, conversationId };
    }),
  );
}
