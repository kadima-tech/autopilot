import { EventEmitter } from "node:events";
import type { ChatRef, ChatStoredEvent, EventInput, NoteCaptureView, StoredEvent, WorkstreamView } from "@autopilot/contracts";
import { capEventPayload, capStoredEvent, parseEvent } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { lockWorkstream, refreshWorkstream } from "./projector";
import { loadNoteCaptureView } from "./note-capture";
import { loadWorkstreamView } from "./views";

/**
 * A stored row from a chat other than a workstream. It travels as its own
 * kind so every consumer of `kind: "event"` keeps seeing workstream rows only.
 */
export interface ChatStreamMessage {
  kind: "chat";
  seq: number;
  surface: ChatRef["surface"];
  id: string;
  event: ChatStoredEvent;
}

/** A chat's turn or cards changed without a stored row; clients refetch its view. */
export interface ChatHintMessage {
  kind: "chat";
  surface: ChatRef["surface"];
  id: string;
  seq?: undefined;
  event?: undefined;
}

export type StreamMessage =
  | { kind: "event"; seq: number; event: StoredEvent }
  | ChatStreamMessage
  | ChatHintMessage
  | { kind: "workstream"; workstream: WorkstreamView }
  | { kind: "planning"; projectId: string; conversationId: string }
  | { kind: "design" }
  | { kind: "board" }
  | { kind: "notes"; projectId: string }
  | { kind: "note-capture"; capture: NoteCaptureView }
  | { kind: "note-captures" }
  | { kind: "projects" }
  | { kind: "runtime" }
  | { kind: "workspace" }
  | { kind: "canvas"; projectId: string }
  | { kind: "ready" };

export type ReplayMessage = { kind: "event"; seq: number; event: StoredEvent } | ChatStreamMessage;

export interface ChatPage {
  /** Oldest first. */
  events: ChatStoredEvent[];
  /** True when rows beyond the page (older for `before`, newer for `after`) exist. */
  hasMore: boolean;
}

const EVENT_COLUMNS = `seq, workstream_id, run_id, type, payload, actor_id, created_at`;
const CHAT_COLUMNS = `seq, chat_surface, chat_id, turn_id, type, payload, actor_id, created_at`;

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

function mapChatRow(row: Record<string, any>): ChatStoredEvent {
  return {
    seq: Number(row.seq),
    surface: row.chat_surface,
    chatId: row.chat_id,
    turnId: row.turn_id ?? null,
    type: row.type,
    payload: capEventPayload(row.type, row.payload ?? {}),
    actorId: row.actor_id,
    createdAt: toIso(row.created_at)!,
  };
}

function chatMessage(event: ChatStoredEvent): ChatStreamMessage {
  return { kind: "chat", seq: event.seq, surface: event.surface, id: event.chatId, event };
}

/** Rows written before the chat columns existed have no surface; they are workstream rows. */
function isWorkstreamRow(row: Record<string, any>): boolean {
  return row.chat_surface === null || row.chat_surface === undefined || row.chat_surface === "workstream";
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
      return false;
    case "run.progress": {
      const payload = event.payload as { step?: unknown; total?: unknown };
      return typeof payload.step === "number" || typeof payload.total === "number";
    }
    default:
      return true;
  }
}

async function insertWorkstreamEvents(
  db: Db,
  workstreamId: string,
  parsed: Array<{ event: EventInput; createdAt: string | null }>,
  actorId: string,
): Promise<StoredEvent[]> {
  const stored: StoredEvent[] = [];
  await db.tx(async (tx) => {
    for (const { event, createdAt } of parsed) {
      const runId = ((event as any).runId ?? (event.payload as any)?.runId ?? null) as string | null;
      const row = await tx.one<Record<string, any>>(
        `insert into events (workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
         values ($1,$2,$3,$4::jsonb,$5,coalesce($6::timestamptz, now()),'workstream',$1,$2)
         returning seq, created_at`,
        [workstreamId, runId, event.type, JSON.stringify(event.payload), actorId, createdAt],
      );
      stored.push({
        seq: Number(row!.seq),
        workstreamId,
        runId,
        type: event.type,
        payload: event.payload as Record<string, unknown>,
        actorId,
        createdAt: toIso(row!.created_at)!,
      });
    }
  });
  return stored;
}

/**
 * C2 — the single write path. Nothing writes state directly; callers append
 * events and the projector derives the rest.
 */
export class EventStore {
  /** Every message, for in-process consumers and, with `AUTOPILOT_STREAM=typescript`, for `/api/stream`. */
  readonly bus = new EventEmitter();
  private forward: ((message: StreamMessage) => void) | null = null;

  constructor(private db: Db) {
    this.bus.setMaxListeners(1000);
  }

  /**
   * Announce a change this process made: on the bus, and to the Rust server
   * when it serves the stream (`forwardTo`). Messages another process
   * announced are emitted on the bus only (`stream-bridge.ts`).
   */
  publish(message: StreamMessage) {
    this.bus.emit("message", message);
    this.forward?.(message);
  }

  forwardTo(forward: (message: StreamMessage) => void) {
    this.forward = forward;
  }

  async append(workstreamId: string, inputs: EventInput[], actorId = "local-user"): Promise<StoredEvent[]> {
    // Agent output streams many rows a second and projects nothing, so it skips the lock.
    const lock = inputs.some((input) => affectsProjection(input));
    return (await this.transact(workstreamId, actorId, async (_tx, append) => append(inputs), { lock })).stored;
  }

  /**
   * Append only if `when` holds, read under the workstream's lock so no other
   * append can change the projection between the check and the write. Null
   * when it did not hold.
   */
  async appendIf(
    workstreamId: string,
    inputs: EventInput[],
    actorId: string,
    when: (tx: Db) => Promise<boolean>,
  ): Promise<StoredEvent[] | null> {
    const done = await this.transact(workstreamId, actorId, async (tx, append) => {
      if (!(await when(tx))) return false;
      append(inputs);
      return true;
    });
    return done.result ? done.stored : null;
  }

  /**
   * One transaction under the workstream's lock: `fn` reads what it must,
   * writes columns the projector does not own, and queues events with
   * `append`; the events are then stored and projected before the commit, and
   * published after it. The projection a client receives is the log as of
   * this transaction, never an older fold written last.
   */
  async transact<T>(
    workstreamId: string,
    actorId: string,
    fn: (tx: Db, append: (inputs: EventInput[]) => void) => Promise<T>,
    options: { lock?: boolean } = {},
  ): Promise<{ result: T; stored: StoredEvent[] }> {
    const written = await this.db.tx(async (tx) => {
      if (options.lock !== false) await lockWorkstream(tx, workstreamId);
      const queued: Array<{ event: EventInput; createdAt: string | null }> = [];
      const result = await fn(tx, (inputs) => {
        for (const input of inputs) queued.push({ event: boundedEvent(input as EventInput), createdAt: input.createdAt ?? null });
      });
      const stored = queued.length > 0 ? await insertWorkstreamEvents(tx, workstreamId, queued, actorId) : [];
      const projects = queued.some(({ event }) => affectsProjection(event));
      return { result, stored, view: projects ? await refreshWorkstream(tx, workstreamId) : null };
    });

    for (const event of written.stored) this.publish({ kind: "event", seq: event.seq, event } satisfies StreamMessage);
    if (written.view) this.publish({ kind: "workstream", workstream: written.view } satisfies StreamMessage);

    return { result: written.result, stored: written.stored };
  }

  /** Append without touching the projection (used for batched internal flows). */
  async appendRaw(workstreamId: string, inputs: EventInput[], actorId = "local-user"): Promise<StoredEvent[]> {
    const parsed = inputs.map((input) => ({
      event: boundedEvent(input as EventInput),
      createdAt: input.createdAt ?? null,
    }));
    return insertWorkstreamEvents(this.db, workstreamId, parsed, actorId);
  }

  /**
   * Append one row to a chat. Workstream refs go through `append`, so the
   * projection stays current; the other surfaces keep `workstream_id` and
   * `run_id` null, which is what keeps them out of every workstream reader.
   *
   * With `db` the row is written in the caller's transaction and not
   * published: the caller passes it to `publishChat` after commit, so a
   * rolled-back row never reaches a client.
   */
  async appendChat(
    ref: ChatRef,
    turnId: string | null,
    type: string,
    payload: Record<string, unknown>,
    options: { db?: Db; actorId?: string; createdAt?: string } = {},
  ): Promise<ChatStoredEvent> {
    if (ref.surface === "workstream") {
      const input = { type, payload: turnId ? { ...payload, runId: turnId } : payload, createdAt: options.createdAt } as EventInput;
      const [stored] = await this.append(ref.id, [input], options.actorId);
      return {
        seq: stored!.seq,
        surface: "workstream",
        chatId: ref.id,
        turnId: stored!.runId,
        type: stored!.type,
        payload: stored!.payload,
        actorId: stored!.actorId,
        createdAt: stored!.createdAt,
      };
    }
    const row = await (options.db ?? this.db).one<Record<string, any>>(
      `insert into events (workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
       values (null, null, $1, $2::jsonb, $3, coalesce($4::timestamptz, now()), $5, $6, $7)
       returning ${CHAT_COLUMNS}`,
      [
        type,
        JSON.stringify(capEventPayload(type, payload)),
        options.actorId ?? "local-user",
        options.createdAt ?? null,
        ref.surface,
        ref.id,
        turnId,
      ],
    );
    const stored = mapChatRow(row!);
    if (!options.db) this.publishChat([stored]);
    return stored;
  }

  publishChat(events: ChatStoredEvent[]) {
    for (const event of events) this.publish(chatMessage(event) satisfies StreamMessage);
  }

  /**
   * Publish a workstream row another process stored and projected (the Rust
   * server sends its `seq` through Postgres; see `stream-bridge.ts`), as
   * `transact` publishes its own.
   */
  async publishStoredEvent(seq: number): Promise<boolean> {
    const row = await this.db.one<Record<string, any>>(
      `select ${EVENT_COLUMNS} from events where seq = $1 and workstream_id is not null and (chat_surface is null or chat_surface = 'workstream')`,
      [seq],
    );
    if (!row) return false;
    const event = mapEventRow(row);
    this.bus.emit("message", { kind: "event", seq: event.seq, event } satisfies StreamMessage);
    return true;
  }

  /** Publish a workstream's projection after another process refreshed it. */
  /** Publish a note capture the Rust server wrote and announced by id. */
  async publishStoredCapture(captureId: string): Promise<boolean> {
    const capture = await loadNoteCaptureView(this.db, captureId);
    if (!capture) return false;
    this.bus.emit("message", { kind: "note-capture", capture } satisfies StreamMessage);
    return true;
  }

  async publishStoredWorkstream(workstreamId: string): Promise<boolean> {
    const view = await loadWorkstreamView(this.db, workstreamId);
    if (!view) return false;
    this.bus.emit("message", { kind: "workstream", workstream: view } satisfies StreamMessage);
    return true;
  }

  /**
   * Publish a chat row another process stored (the Rust server sends its
   * `seq` through Postgres; see `stream-bridge.ts`).
   */
  async publishStoredChat(seq: number): Promise<boolean> {
    const row = await this.db.one<Record<string, any>>(
      `select ${CHAT_COLUMNS} from events where seq = $1 and chat_surface is not null and chat_surface <> 'workstream'`,
      [seq],
    );
    if (!row) return false;
    this.bus.emit("message", chatMessage(mapChatRow(row)) satisfies StreamMessage);
    return true;
  }

  /**
   * A bounded page of one chat, oldest first. `before` pages towards older
   * history (the newest page when omitted); `after` reads forward to resume.
   *
   * `alignActivity` keeps a page from starting inside an activity burst: when
   * its oldest row is one of those types, the page grows back to the burst's
   * first row. A page projected from the middle of a burst would otherwise
   * become another collapsible group, so the same burst would appear once per
   * page as older history is loaded.
   */
  async readChat(
    ref: ChatRef,
    options: {
      before?: number | null;
      after?: number | null;
      limit?: number;
      alignActivity?: ReadonlySet<string>;
    } = {},
  ): Promise<ChatPage> {
    const limit = Math.max(1, Math.min(2000, Math.trunc(options.limit ?? 500)));
    if (options.after !== undefined && options.after !== null) {
      const rows = await this.db.rows<Record<string, any>>(
        `select ${CHAT_COLUMNS} from events
          where chat_surface = $1 and chat_id = $2 and seq > $3 order by seq asc limit $4`,
        [ref.surface, ref.id, options.after, limit + 1],
      );
      const hasMore = rows.length > limit;
      return { events: (hasMore ? rows.slice(0, limit) : rows).map(mapChatRow), hasMore };
    }
    const rows = await this.db.rows<Record<string, any>>(
      `select ${CHAT_COLUMNS} from events
        where chat_surface = $1 and chat_id = $2 and ($3::bigint is null or seq < $3)
        order by seq desc limit $4`,
      [ref.surface, ref.id, options.before ?? null, limit + 1],
    );
    let page = (rows.length > limit ? rows.slice(0, limit) : rows).reverse();
    let hasMore = rows.length > limit;
    if (options.alignActivity?.size && page.length > 0 && options.alignActivity.has(String(page[0]!.type))) {
      const aligned = await this.activityBurstStart(ref, Number(page[0]!.seq), options.alignActivity);
      page = [...aligned.events, ...page];
      hasMore = aligned.hasMore;
    }
    return { events: page.map(mapChatRow), hasMore };
  }

  /**
   * Rows of the activity burst that ends just before `before`, oldest first.
   * `hasMore` says whether a row older than the burst remains.
   */
  private async activityBurstStart(
    ref: ChatRef,
    before: number,
    activity: ReadonlySet<string>,
  ): Promise<{ events: Record<string, any>[]; hasMore: boolean }> {
    const CHUNK = 500;
    const events: Record<string, any>[] = [];
    let cursor = before;
    for (;;) {
      const rows = await this.db.rows<Record<string, any>>(
        `select ${CHAT_COLUMNS} from events
          where chat_surface = $1 and chat_id = $2 and seq < $3
          order by seq desc limit $4`,
        [ref.surface, ref.id, cursor, CHUNK + 1],
      );
      let next = 0;
      while (next < rows.length && activity.has(String(rows[next]!.type))) next += 1;
      if (next < rows.length) {
        // The first non-activity row is older than the burst and stays for the
        // next page; everything after it belongs to the burst.
        events.push(...rows.slice(0, next));
        return { events: events.reverse(), hasMore: true };
      }
      events.push(...rows);
      if (rows.length <= CHUNK) return { events: events.reverse(), hasMore: false };
      cursor = Number(rows[rows.length - 1]!.seq);
    }
  }

  /**
   * Every row after `cursor`, as the stream sends it: workstream rows as
   * `kind: "event"`, every other chat as `kind: "chat"`.
   */
  async replaySince(cursor: number, limit = 500): Promise<ReplayMessage[]> {
    const rows = await this.db.rows<Record<string, any>>(
      `select ${EVENT_COLUMNS}, chat_surface, chat_id, turn_id
         from events where seq > $1 order by seq asc limit $2`,
      [cursor, limit],
    );
    return rows.map((row): ReplayMessage => {
      if (isWorkstreamRow(row)) {
        const event = mapEventRow(row);
        return { kind: "event", seq: event.seq, event };
      }
      return chatMessage(mapChatRow(row));
    });
  }

  /** Workstream rows after `cursor`; other chats are skipped. */
  async since(cursor: number, limit = 500): Promise<StoredEvent[]> {
    const rows = await this.db.rows<Record<string, any>>(
      `select ${EVENT_COLUMNS}
         from events where seq > $1 and (chat_surface is null or chat_surface = 'workstream')
        order by seq asc limit $2`,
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
}
