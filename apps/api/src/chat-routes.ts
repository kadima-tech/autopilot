import type { FastifyInstance, FastifyRequest } from "fastify";
import { z } from "zod";
import {
  ChatSurface,
  chatEntriesFromDesignEvents,
  chatEntriesFromEvents,
  workstreamProjection,
  type ChatEntry,
  type ChatRef,
  type ChatTurnState,
} from "@autopilot/contracts";
import type { Db } from "./db";
import { loadDesignReviewView } from "./domain/design-review";
import type { PlanningService } from "./domain/planning";
import type { EventStore } from "./domain/store";

/** A chat page as entries. `spec` joins it when the chat engine lands (C7). */
export interface ChatPageView {
  ref: ChatRef;
  turn: ChatTurnState | null;
  entries: ChatEntry[];
  hasOlder: boolean;
}

const Query = z.object({
  before: z.coerce.number().int().positive().optional(),
  limit: z.coerce.number().int().min(1).max(1000).default(200),
});

type Row = Record<string, any>;

function turnState(row: Row | null): ChatTurnState | null {
  if (!row) return null;
  return {
    id: String(row.id),
    status: row.status,
    adapter: String(row.adapter ?? ""),
    model: String(row.model ?? ""),
    error: row.error ?? null,
  };
}

export function registerChatRoutes(app: FastifyInstance, deps: { db: Db; store: EventStore; planning: PlanningService }) {
  const { db, store, planning } = deps;

  app.get(
    "/api/chat/:surface/:id",
    async (req: FastifyRequest<{ Params: { surface: string; id: string }; Querystring: Record<string, string> }>, reply) => {
      const surface = ChatSurface.safeParse(req.params.surface);
      if (!surface.success) return reply.code(404).send({ error: "unknown chat surface" });
      const query = Query.safeParse(req.query ?? {});
      if (!query.success) return reply.code(400).send({ error: query.error.issues[0]?.message ?? "invalid query" });
      const ref: ChatRef = { surface: surface.data, id: req.params.id };
      const { before, limit } = query.data;

      if (ref.surface === "workstream") {
        const ws = await db.one<Row>(`select status from workstreams where id = $1`, [ref.id]);
        if (!ws) return reply.code(404).send({ error: "not found" });
        const page = await store.readChat(ref, { before, limit });
        const run = await db.one<Row>(
          `select id, status, adapter, model, error from runs where workstream_id = $1 order by created_at desc, id desc limit 1`,
          [ref.id],
        );
        const turn = turnState(run);
        const live = turn?.status === "running";
        return {
          ref,
          turn,
          entries: chatEntriesFromEvents(workstreamProjection, page.events, { live }),
          hasOlder: page.hasMore,
        } satisfies ChatPageView;
      }

      if (ref.surface === "design") {
        const review = await loadDesignReviewView(db, ref.id);
        if (!review) return reply.code(404).send({ error: "not found" });
        const page = await store.readChat(ref, { before, limit });
        const execution = await db.one<Row>(
          `select id, status, harness as adapter, request->>'model' as model, error
             from design_executions where review_id = $1 order by created_at desc, id desc limit 1`,
          [ref.id],
        );
        const turn = turnState(execution);
        const entries = chatEntriesFromDesignEvents(review, page.events, {
          live: turn?.status === "running",
          latestPage: before === undefined,
        });
        return { ref, turn, entries, hasOlder: page.hasMore } satisfies ChatPageView;
      }

      try {
        const view = await planning.chatEntries(ref, { before, limit });
        return { ref, turn: turnState(view.turn), entries: view.entries, hasOlder: view.hasOlder } satisfies ChatPageView;
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        return reply.code(/not found/i.test(message) ? 404 : 400).send({ error: message });
      }
    },
  );
}
