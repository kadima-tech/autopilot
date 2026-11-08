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
 * Whether appending this event can change the workstream projection.
 *
 * Agent output (messages, tool calls, thinking) is high-volume and does not
 * affect status or stats. Replaying the whole event log for every token made a
 * streaming run quadratic; those events are now stream-only. Progress events
 * are projected only when they carry a step, because that is all `project()`
 * reads from them.
 */
function affectsProjection(event: EventInput): boolean {
  switch (event.type) {
    case "agent.message":
    case "agent.image":
    case "tool.call":
    case "user.message":
      return false;
    case "run.progress": {
      const payload = event.payload as { step?: unknown; total?: unknown };
      return typeof payload.step === "number" || typeof payload.total === "number";
    }
    default:
      return true;
  }
}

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
    const parsed = inputs.map((input) => ({
      event: parseEvent(input as { type: string; payload: unknown }),
      createdAt: input.createdAt ?? null,
    }));
    const stored: StoredEvent[] = [];

    await this.db.tx(async (tx) => {
      for (const { event, createdAt } of parsed) {
        const row = await tx.one<Record<string, any>>(
          `insert into events (workstream_id, run_id, type, payload, actor_id, created_at)
           values ($1,$2,$3,$4::jsonb,$5,coalesce($6::timestamptz, now()))
           returning seq, created_at`,
          [
            workstreamId,
            (event as any).runId ?? (event.payload as any)?.runId ?? null,
            event.type,
            JSON.stringify(event.payload),
            actorId,
            createdAt,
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

    const view = parsed.some(({ event }) => affectsProjection(event))
      ? await refreshWorkstream(this.db, workstreamId)
      : null;

    for (const event of stored) this.bus.emit("message", { kind: "event", seq: event.seq, event } satisfies StreamMessage);
    if (view) this.bus.emit("message", { kind: "workstream", workstream: view } satisfies StreamMessage);

    return stored;
  }

  /** Append without touching the projection (used for batched internal flows). */
  async appendRaw(workstreamId: string, inputs: EventInput[], actorId = "local-user"): Promise<StoredEvent[]> {
    const parsed = inputs.map((input) => ({
      event: parseEvent(input as { type: string; payload: unknown }),
      createdAt: input.createdAt ?? null,
    }));
    const stored: StoredEvent[] = [];
    await this.db.tx(async (tx) => {
      for (const { event, createdAt } of parsed) {
        const row = await tx.one<Record<string, any>>(
          `insert into events (workstream_id, run_id, type, payload, actor_id, created_at)
           values ($1,$2,$3,$4::jsonb,$5,coalesce($6::timestamptz, now())) returning seq, created_at`,
          [
            workstreamId,
            (event as any).runId ?? (event.payload as any)?.runId ?? null,
            event.type,
            JSON.stringify(event.payload),
            actorId,
            createdAt,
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
