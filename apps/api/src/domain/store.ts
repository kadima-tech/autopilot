import { EventEmitter } from "node:events";
import type { EventInput, StoredEvent, WorkstreamView } from "@autopilot/contracts";
import { parseEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { refreshWorkstream } from "./projector";

export type StreamMessage =
  | { kind: "event"; seq: number; event: StoredEvent }
  | { kind: "workstream"; workstream: WorkstreamView }
  | { kind: "runtime" }
  | { kind: "ready" };

/**
 * C2 — the single write path. Nothing writes state directly; callers append
 * events and the projector derives the rest.
 */
export class EventStore {
  readonly bus = new EventEmitter();

  constructor(private db: Db) {
    this.bus.setMaxListeners(1000);
  }

  async append(workstreamId: string, inputs: EventInput[], actorId = "local-user"): Promise<StoredEvent[]> {
    const parsed = inputs.map((input) => parseEvent(input as { type: string; payload: unknown }));
    const stored: StoredEvent[] = [];

    await this.db.tx(async (tx) => {
      for (const event of parsed) {
        const row = await tx.one<Record<string, any>>(
          `insert into events (workstream_id, run_id, type, payload, actor_id)
           values ($1,$2,$3,$4::jsonb,$5)
           returning seq, created_at`,
          [
            workstreamId,
            (event as any).runId ?? (event.payload as any)?.runId ?? null,
            event.type,
            JSON.stringify(event.payload),
            actorId,
          ],
        );
        stored.push({
          seq: Number(row!.seq),
          workstreamId,
          runId: ((event as any).runId ?? (event.payload as any)?.runId ?? null) as string | null,
          type: event.type,
          payload: event.payload as Record<string, unknown>,
          actorId,
          createdAt: toIso(row!.created_at)!,
        });
      }
    });

    const view = await refreshWorkstream(this.db, workstreamId);

    for (const event of stored) this.bus.emit("message", { kind: "event", seq: event.seq, event } satisfies StreamMessage);
    if (view) this.bus.emit("message", { kind: "workstream", workstream: view } satisfies StreamMessage);

    return stored;
  }

  /** Append without touching the projection (used for batched internal flows). */
  async appendRaw(workstreamId: string, inputs: EventInput[], actorId = "local-user"): Promise<StoredEvent[]> {
    const parsed = inputs.map((input) => parseEvent(input as { type: string; payload: unknown }));
    const stored: StoredEvent[] = [];
    await this.db.tx(async (tx) => {
      for (const event of parsed) {
        const row = await tx.one<Record<string, any>>(
          `insert into events (workstream_id, run_id, type, payload, actor_id)
           values ($1,$2,$3,$4::jsonb,$5) returning seq, created_at`,
          [workstreamId, (event.payload as any)?.runId ?? null, event.type, JSON.stringify(event.payload), actorId],
        );
        stored.push({
          seq: Number(row!.seq),
          workstreamId,
          runId: ((event.payload as any)?.runId ?? null) as string | null,
          type: event.type,
          payload: event.payload as Record<string, unknown>,
          actorId,
          createdAt: toIso(row!.created_at)!,
        });
      }
    });
    return stored;
  }

  async since(cursor: number, limit = 500): Promise<StoredEvent[]> {
    const rows = await this.db.rows<Record<string, any>>(
      `select seq, workstream_id, run_id, type, payload, actor_id, created_at
         from events where seq > $1 order by seq asc limit $2`,
      [cursor, limit],
    );
    return rows.map((r) => ({
      seq: Number(r.seq),
      workstreamId: r.workstream_id,
      runId: r.run_id,
      type: r.type,
      payload: r.payload ?? {},
      actorId: r.actor_id,
      createdAt: toIso(r.created_at)!,
    }));
  }

  async forWorkstream(workstreamId: string, after = 0, limit = 2000): Promise<StoredEvent[]> {
    const rows = await this.db.rows<Record<string, any>>(
      `select seq, workstream_id, run_id, type, payload, actor_id, created_at
         from events where workstream_id = $1 and seq > $2 order by seq asc limit $3`,
      [workstreamId, after, limit],
    );
    return rows.map((r) => ({
      seq: Number(r.seq),
      workstreamId: r.workstream_id,
      runId: r.run_id,
      type: r.type,
      payload: r.payload ?? {},
      actorId: r.actor_id,
      createdAt: toIso(r.created_at)!,
    }));
  }
}
