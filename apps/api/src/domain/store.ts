import { EventEmitter } from "node:events";
import type { EventInput, NoteCaptureView, StoredEvent, WorkstreamView } from "@autopilot/contracts";
import { capEventPayload, capStoredEvent, parseEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { refreshWorkstream } from "./projector";

export type StreamMessage =
  | { kind: "event"; seq: number; event: StoredEvent }
  | { kind: "workstream"; workstream: WorkstreamView }
  | { kind: "planning"; projectId: string; conversationId: string }
  | { kind: "design" }
  | { kind: "board" }
  | { kind: "notes"; projectId: string }
  | { kind: "note-capture"; capture: NoteCaptureView }
  | { kind: "note-captures" }
  | { kind: "projects" }
  | { kind: "runtime" }
  | { kind: "ready" };

export interface WorkstreamEventPage {
  /** Oldest first, so a backwards page can be prepended as-is. */
  events: StoredEvent[];
  /** True when events older than `events[0]` still exist. */
  hasMore: boolean;
}

const EVENT_COLUMNS = `seq, workstream_id, run_id, type, payload, actor_id, created_at`;

function mapEventRow(row: Record<string, any>): StoredEvent {
  return capStoredEvent({
    seq: Number(row.seq),
    workstreamId: row.workstream_id,
    runId: row.run_id,
    type: row.type,
    payload: row.payload ?? {},
    actorId: row.actor_id,
    createdAt: toIso(row.created_at)!,
  });
}

/**
 * Parse and bound an event before it is written.
 *
 * The worker already caps what it sends, but the event log is also written by
 * imports and by older workers, so the store is the one place every event goes
 * through. Bounding here keeps a single huge tool result from becoming a large
 * database row, a large SSE frame and a large browser object forever.
 */
function boundedEvent(input: EventInput): EventInput {
  const event = parseEvent(input as { type: string; payload: unknown });
  const payload = capEventPayload(event.type, event.payload as Record<string, unknown>);
  return payload === event.payload ? event : ({ ...event, payload } as EventInput);
}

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
    // A model-mismatch report is provenance for the advisory map; it does not
    // change workstream status or stats, so replaying the projection is waste.
    case "repo.model_mismatch":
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
      event: boundedEvent(input as EventInput),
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
      event: boundedEvent(input as EventInput),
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
      `select ${EVENT_COLUMNS}
         from events where seq > $1 order by seq asc limit $2`,
      [cursor, limit],
    );
    return rows.map(mapEventRow);
  }

  async forWorkstream(workstreamId: string, after = 0, limit = 2000): Promise<StoredEvent[]> {
    const rows = await this.db.rows<Record<string, any>>(
      `select ${EVENT_COLUMNS}
         from events where workstream_id = $1 and seq > $2 order by seq asc limit $3`,
      [workstreamId, after, limit],
    );
    return rows.map(mapEventRow);
  }

  /**
   * A bounded page of one workstream's events, read backwards from the newest.
   *
   * The activity panel only needs the newest events, so `before` pages towards
   * older history instead of replaying the whole workstream. The extra row
   * tells the caller whether an older page exists without a second count.
   */
  async forWorkstreamPage(
    workstreamId: string,
    options: { before?: number | null; limit?: number } = {},
  ): Promise<WorkstreamEventPage> {
    const limit = Math.max(1, Math.min(2000, Math.trunc(options.limit ?? 500)));
    const before = options.before ?? null;
    const rows =
      before === null
        ? await this.db.rows<Record<string, any>>(
            `select ${EVENT_COLUMNS}
               from events where workstream_id = $1 order by seq desc limit $2`,
            [workstreamId, limit + 1],
          )
        : await this.db.rows<Record<string, any>>(
            `select ${EVENT_COLUMNS}
               from events where workstream_id = $1 and seq < $2 order by seq desc limit $3`,
            [workstreamId, before, limit + 1],
          );

    const hasMore = rows.length > limit;
    const page = hasMore ? rows.slice(0, limit) : rows;
    return { events: page.reverse().map(mapEventRow), hasMore };
  }
}
