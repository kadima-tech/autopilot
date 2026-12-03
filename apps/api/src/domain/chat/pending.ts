import type { ChatDeliveryMode, ChatPendingMessage, ChatRef } from "@autopilot/contracts";
import type { Db } from "../../db";
import { toIso } from "../../db";
import { newId } from "../ids";

type Row = Record<string, any>;

/** Rows the user still sees above the composer. */
const WAITING = ["pending", "delivering", "failed"] as const;

/** Delivery order: an explicit steer first, then send order. */
const ORDER = `(mode = 'steer') desc, position asc, created_at asc, id asc`;

export interface PendingInput {
  requestKey: string;
  text: string;
  attachments?: unknown[];
  mode: ChatDeliveryMode;
  adapter?: string;
  model?: string;
  profileId?: string;
}

export function pendingAttachments(value: unknown): ChatPendingMessage["attachments"] {
  const parsed = typeof value === "string" ? (() => { try { return JSON.parse(value); } catch { return []; } })() : value;
  return Array.isArray(parsed) ? parsed : [];
}

export function pendingView(row: Row): ChatPendingMessage {
  return {
    id: String(row.id),
    text: String(row.text),
    attachments: pendingAttachments(row.attachments),
    mode: row.mode === "steer" ? "steer" : "queue",
    status: row.status === "failed" ? "failed" : row.status === "delivering" ? "delivering" : "pending",
    error: row.error ?? null,
    sentAt: toIso(row.created_at)!,
    updatedAt: toIso(row.updated_at)!,
  };
}

/**
 * The store behind queue and steer: messages a chat accepted while a turn was
 * running. Every write is conditional on the row's status, so a message is
 * claimed for delivery once and cannot be edited or removed after that.
 */
export class PendingMessages {
  constructor(private db: Db) {}

  /** Waiting messages in delivery order. */
  list(ref: ChatRef): Promise<Row[]> {
    return this.db.rows<Row>(
      `select * from chat_pending_messages where surface = $1 and chat_id = $2 and status = any($3::text[]) order by ${ORDER}`,
      [ref.surface, ref.id, WAITING],
    );
  }

  /** The message delivery would take next, whatever its status. */
  async head(ref: ChatRef): Promise<Row | null> {
    return (await this.list(ref))[0] ?? null;
  }

  async waiting(ref: ChatRef): Promise<number> {
    const row = await this.db.one<Row>(
      `select count(*)::int as n from chat_pending_messages where surface = $1 and chat_id = $2 and status = any($3::text[])`,
      [ref.surface, ref.id, WAITING],
    );
    return Number(row?.n ?? 0);
  }

  get(id: string): Promise<Row | null> {
    return this.db.one<Row>(`select * from chat_pending_messages where id = $1`, [id]);
  }

  /** Record a message; a retry of the same request key returns the first row. */
  async add(ref: ChatRef, input: PendingInput): Promise<Row> {
    const inserted = await this.db.one<Row>(
      `insert into chat_pending_messages (id, surface, chat_id, request_key, position, text, attachments, mode, adapter, model, profile_id)
       values ($1, $2, $3, $4,
               (select coalesce(max(position), 0) + 1 from chat_pending_messages where surface = $2 and chat_id = $3),
               $5, $6::jsonb, $7, $8, $9, $10)
       on conflict (surface, chat_id, request_key) do nothing returning *`,
      [newId("pmsg"), ref.surface, ref.id, input.requestKey, input.text, JSON.stringify(input.attachments ?? []), input.mode, input.adapter ?? null, input.model ?? null, input.profileId ?? null],
    );
    if (inserted) return inserted;
    const existing = await this.db.one<Row>(
      `select * from chat_pending_messages where surface = $1 and chat_id = $2 and request_key = $3`,
      [ref.surface, ref.id, input.requestKey],
    );
    if (!existing) throw new Error("The message could not be recorded. Try again.");
    return existing;
  }

  /** Take a message for delivery. False when another caller already has it or it changed. */
  async claim(id: string): Promise<boolean> {
    return Boolean(
      await this.db.one(
        `update chat_pending_messages set status = 'delivering', error = null, updated_at = now()
          where id = $1 and status = 'pending' returning id`,
        [id],
      ),
    );
  }

  async delivered(id: string, turnId: string | null) {
    await this.db.rows(
      `update chat_pending_messages set status = 'delivered', turn_id = $2, delivered_at = now(), updated_at = now()
        where id = $1 and status = 'delivering'`,
      [id, turnId],
    );
  }

  /** Put a claimed message back; it is delivered when the chat is free. */
  async release(id: string) {
    await this.db.rows(
      `update chat_pending_messages set status = 'pending', updated_at = now() where id = $1 and status = 'delivering'`,
      [id],
    );
  }

  async failed(id: string, error: string) {
    await this.db.rows(
      `update chat_pending_messages set status = 'failed', error = $2, updated_at = now() where id = $1 and status = 'delivering'`,
      [id, error.slice(0, 2000)],
    );
  }

  /**
   * Change a waiting message. Returns null when it is no longer editable
   * (delivery started, delivered or removed) or belongs to another chat.
   */
  update(ref: ChatRef, id: string, change: { text?: string; mode?: ChatDeliveryMode }): Promise<Row | null> {
    return this.db.one<Row>(
      `update chat_pending_messages set text = coalesce($4, text), mode = coalesce($5, mode), updated_at = now()
        where id = $1 and surface = $2 and chat_id = $3 and status in ('pending','failed') returning *`,
      [id, ref.surface, ref.id, change.text ?? null, change.mode ?? null],
    );
  }

  remove(ref: ChatRef, id: string): Promise<Row | null> {
    return this.db.one<Row>(
      `update chat_pending_messages set status = 'removed', updated_at = now()
        where id = $1 and surface = $2 and chat_id = $3 and status in ('pending','failed') returning *`,
      [id, ref.surface, ref.id],
    );
  }

  /** Make a message whose delivery failed deliverable again. */
  retry(ref: ChatRef, id: string): Promise<Row | null> {
    return this.db.one<Row>(
      `update chat_pending_messages set status = 'pending', error = null, updated_at = now()
        where id = $1 and surface = $2 and chat_id = $3 and status in ('pending','failed') returning *`,
      [id, ref.surface, ref.id],
    );
  }

  /**
   * At boot: a delivery cut off by a crash goes back to pending. Its request
   * key makes the redelivery return the turn it may already have started.
   * Returns the chats that have messages waiting.
   */
  async recover(skip: readonly string[] = []): Promise<ChatRef[]> {
    await this.db.rows(`update chat_pending_messages set status = 'pending', updated_at = now() where status = 'delivering' and surface <> all($1::text[])`, [skip]);
    const rows = await this.db.rows<Row>(
      `select distinct surface, chat_id from chat_pending_messages where status = 'pending' and surface <> all($1::text[])`, [skip],
    );
    return rows.map((row) => ({ surface: row.surface, id: String(row.chat_id) }) as ChatRef);
  }
}
