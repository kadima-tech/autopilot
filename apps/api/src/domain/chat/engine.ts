import { randomUUID } from "node:crypto";
import type { ChatDecisionWidget, ChatDelivery, ChatDeliveryMode, ChatEntry, ChatHarnessChoice, ChatRef, ChatSurface, ChatTurnState, ChatView, VoiceOrigin, VoiceTarget, VoiceView } from "@autopilot/contracts";
import type { Db } from "../../db";
import type { EventStore, StreamMessage } from "../store";
import { CHAT_SPECS } from "./specs";
import { PendingMessages, pendingAttachments, pendingView } from "./pending";
import { activeTurn, latestTurn } from "./turn-store";

type Row = Record<string, any>;

/** A refusal the caller can show as is; `status` is the HTTP status for routes. */
export class ChatError extends Error {
  constructor(message: string, readonly status: 400 | 404 | 409 = 400) {
    super(message);
  }
}

export interface ChatSendInput {
  /** Only the supervisor handler consumes this explicit, project-scoped destination. */
  supervisorTarget?: { projectId: string; sourceSeq?: number };
  /** Only the voice chat consumes this: who raised the message, the item it is about and what the app was showing. */
  voice?: { origin: VoiceOrigin; about?: VoiceTarget; view?: VoiceView };
  text: string;
  attachments?: unknown[];
  interrupt?: boolean;
  /** Where the engine keeps pending messages: queue (default) or steer. `interrupt` means steer. */
  mode?: ChatDeliveryMode;
  /** Set by the engine when it delivers a message that waited; the handler records it on the message. */
  delivery?: ChatDelivery;
  adapter?: string;
  model?: string;
  /** An imported account of `adapter`; the project's assigned account when omitted. */
  profileId?: string;
  /** Omitted only by the legacy aliases, which had no request key. */
  requestKey?: string;
  actorId?: string;
}

export interface ChatDecideInput {
  widget: ChatDecisionWidget;
  targetId: string;
  decision: string;
  ids?: string[];
  note?: string;
  actorId?: string;
}

export type ChatResult = Record<string, unknown>;

/**
 * Per-surface behaviour behind the engine. Handlers delegate to the existing
 * feature code; they never re-implement it.
 */
export interface ChatHandler {
  readonly surfaces: readonly ChatSurface[];
  /** Refused while another turn holds the chat, for surfaces that cannot queue. */
  readonly busyMessage: string;
  /**
   * The engine keeps this surface's messages sent during a turn (queue and
   * steer, chat/pending.ts) and hands them to `enqueue` one at a time when
   * the chat is free. Otherwise `enqueue` receives the active turn and
   * decides itself (the workstream's run continuation).
   */
  readonly pendingMessages?: boolean;
  /** Throws ChatError(404) when the chat does not exist on this surface. */
  assertExists(ref: ChatRef): Promise<void>;
  /** A result the surface's own store already holds for this request key. */
  existing?(ref: ChatRef, requestKey: string): Promise<ChatResult | null>;
  enqueue(ref: ChatRef, input: ChatSendInput, active: Row | null): Promise<ChatResult>;
  /** `reason` is recorded on the stopped turn; a steer passes its own. */
  stop(ref: ChatRef, active: Row, reason?: string): Promise<void>;
  decide(ref: ChatRef, input: ChatDecideInput): Promise<ChatResult>;
  project(ref: ChatRef, page: { before?: number; limit: number; turn: ChatTurnState | null }): Promise<{ entries: ChatEntry[]; hasOlder: boolean }>;
}

export interface ChatEngineHooks {
  /** Ask the dispatcher to look for work. */
  wake(): void;
}

const PENDING_WAIT_MS = 10_000;
/** Recorded on a turn a steering message stopped. */
export const STEER_REASON = "Interrupted: the user sent a message to change course.";
/** A pending request older than this was abandoned by a crashed process. */
const PENDING_STALE_MS = 120_000;

/** Whether the user picks this chat's harness (it has a picker and takes per-turn overrides). */
function choosable(ref: ChatRef): boolean {
  const spec = CHAT_SPECS[ref.surface];
  return spec.composer.harnessPicker && spec.harness.allowPerTurnOverride;
}

export function turnState(row: Row | null): ChatTurnState | null {
  if (!row) return null;
  return {
    id: String(row.id),
    // A workstream run stays `leased` while a worker holds it; to a client that is a running turn.
    status: row.status === "leased" ? "running" : row.status,
    adapter: String(row.adapter ?? ""),
    model: String(row.model ?? ""),
    profileId: row.profile_id ? String(row.profile_id) : null,
    // A paused run says why in its pause line (limit, reset, next step); the
    // harness's raw failure text behind it is not a second message.
    error: row.status === "paused" ? null : (row.error ?? null),
    ...(row.status === "queued" && row.waiting ? { waiting: String(row.waiting) } : {}),
  };
}

/**
 * One engine for every chat: send, stop, view and decide.
 *
 * The engine owns what is the same everywhere — request-key idempotency, the
 * one-active-turn rule, the chat SSE hint and waking the dispatcher — and
 * hands everything surface-specific to a ChatHandler.
 */
export class ChatEngine {
  private handlers = new Map<ChatSurface, ChatHandler>();
  readonly pending: PendingMessages;
  /** One delivery at a time per chat, so send order is delivery order. */
  private delivering = new Map<string, Promise<unknown>>();

  constructor(
    private db: Db,
    private store: EventStore,
    handlers: ChatHandler[],
    private hooks: ChatEngineHooks = { wake: () => {} },
  ) {
    for (const handler of handlers) for (const surface of handler.surfaces) this.handlers.set(surface, handler);
    this.pending = new PendingMessages(db);
  }

  attachHooks(hooks: ChatEngineHooks) {
    this.hooks = hooks;
  }

  private handler(ref: ChatRef): ChatHandler {
    const handler = this.handlers.get(ref.surface);
    if (!handler) throw new ChatError(`unknown chat surface ${ref.surface}`, 404);
    return handler;
  }

  private changed(ref: ChatRef) {
    this.store.bus.emit("message", { kind: "chat", surface: ref.surface, id: ref.id } satisfies StreamMessage);
  }

  async send(ref: ChatRef, sent: ChatSendInput): Promise<ChatResult> {
    const handler = this.handler(ref);
    const spec = CHAT_SPECS[ref.surface];
    await handler.assertExists(ref);
    if (sent.attachments?.length && !spec.composer.attachments) throw new ChatError("This chat does not take attachments.");
    if ((sent.adapter || sent.profileId) && !spec.harness.allowPerTurnOverride) {
      throw new ChatError("A workstream follow-up keeps its harness. Fork the transcript to continue on another harness.");
    }
    // A message without a harness runs on the one the user chose for this
    // chat, as an explicit override: if it cannot run the send is refused,
    // never routed elsewhere.
    const chosen = !sent.adapter && !sent.profileId && choosable(ref) ? await this.harnessChoice(ref) : null;
    const input: ChatSendInput = chosen
      ? {
          ...sent,
          adapter: chosen.adapter,
          ...(chosen.profileId ? { profileId: chosen.profileId } : {}),
          ...(sent.model || chosen.model ? { model: sent.model || chosen.model! } : {}),
        }
      : sent;
    if (input.interrupt && !spec.composer.interrupt) throw new ChatError("This chat cannot interrupt a running turn; stop it instead.");

    const key = input.requestKey;
    if (key) {
      const prior = await this.claimRequest(ref, key);
      if (prior) return { ...prior, duplicate: true };
      const existing = await handler.existing?.(ref, key);
      if (existing) {
        await this.finishRequest(ref, key, existing);
        return { ...existing, duplicate: true };
      }
    }
    try {
      const active = await activeTurn(this.db, ref.surface, ref.id);
      if (active && !spec.composer.queueWhileRunning) throw new ChatError(handler.busyMessage, 409);
      const result = handler.pendingMessages
        ? await this.sendPending(ref, handler, input, active)
        : await handler.enqueue(ref, input, active);
      if (key) await this.finishRequest(ref, key, result);
      this.changed(ref);
      this.hooks.wake();
      return result;
    } catch (err) {
      if (key) await this.db.rows(`delete from chat_requests where surface = $1 and chat_id = $2 and request_key = $3 and status = 'pending'`, [ref.surface, ref.id, key]);
      throw err;
    }
  }

  /**
   * Send on a surface whose pending messages the engine keeps. A free chat
   * with nothing waiting starts the turn directly, so a refusal reaches the
   * sender with the draft still in hand. Otherwise the message is recorded
   * as pending (shown at once, never lost), a steer stops the running turn,
   * and delivery takes the next message when the chat is free.
   */
  private async sendPending(ref: ChatRef, handler: ChatHandler, input: ChatSendInput, active: Row | null): Promise<ChatResult> {
    const mode: ChatDeliveryMode = input.mode ?? (input.interrupt ? "steer" : "queue");
    if (!active && (await this.pending.waiting(ref)) === 0) {
      try {
        return { ...(await handler.enqueue(ref, input, null)), queued: false };
      } catch (err) {
        // A turn started between the check and the enqueue (another window,
        // or the turn that was finishing): queue behind it instead of failing.
        if (!(await activeTurn(this.db, ref.surface, ref.id))) throw err;
      }
    }
    const row = await this.pending.add(ref, {
      requestKey: input.requestKey ?? randomUUID(),
      text: input.text,
      attachments: input.attachments ?? [],
      mode,
      adapter: input.adapter,
      model: input.model,
      profileId: input.profileId,
    });
    if (row.mode === "steer") await this.steer(ref, handler);
    await this.deliverNext(ref);
    const current = (await this.pending.get(String(row.id))) ?? row;
    return current.status === "delivered"
      ? { turnId: current.turn_id, pendingId: String(current.id), queued: false }
      : { pendingId: String(current.id), mode: current.mode, queued: true, pending: pendingView(current) };
  }

  /** Stop the running turn for a steering message; its end delivers the steer. */
  private async steer(ref: ChatRef, handler: ChatHandler) {
    const active = await activeTurn(this.db, ref.surface, ref.id);
    if (active) await handler.stop(ref, active, STEER_REASON);
  }

  private serialize<T>(ref: ChatRef, fn: () => Promise<T>): Promise<T> {
    const key = `${ref.surface}:${ref.id}`;
    const previous = this.delivering.get(key) ?? Promise.resolve();
    const next = previous.then(fn, fn);
    const settled = next.catch(() => undefined);
    this.delivering.set(key, settled);
    void settled.then(() => {
      if (this.delivering.get(key) === settled) this.delivering.delete(key);
    });
    return next;
  }

  /**
   * Deliver the next pending message when the chat is free: one message per
   * turn, steer first, then send order. A message whose delivery failed stays
   * at the head and holds the ones behind it until the user retries, edits or
   * removes it, so nothing is skipped or reordered silently.
   */
  deliverNext(ref: ChatRef, options: { steerOnly?: boolean } = {}): Promise<void> {
    const handler = this.handler(ref);
    if (!handler.pendingMessages) return Promise.resolve();
    return this.serialize(ref, async () => {
      for (;;) {
        if (await activeTurn(this.db, ref.surface, ref.id)) return;
        const head = await this.pending.head(ref);
        if (!head || head.status === "failed") return;
        if (options.steerOnly && head.mode !== "steer") return;
        if (!(await this.pending.claim(String(head.id)))) continue;
        try {
          const result = await handler.enqueue(
            ref,
            {
              text: String(head.text),
              attachments: pendingAttachments(head.attachments),
              requestKey: String(head.request_key),
              ...(head.adapter ? { adapter: String(head.adapter) } : {}),
              ...(head.model ? { model: String(head.model) } : {}),
              ...(head.profile_id ? { profileId: String(head.profile_id) } : {}),
              delivery: { mode: head.mode === "steer" ? "steer" : "queue", sentAt: new Date(head.created_at).toISOString() },
            },
            null,
          );
          await this.pending.delivered(String(head.id), result.turnId ? String(result.turnId) : null);
          this.hooks.wake();
        } catch (err) {
          // Another turn took the chat first: wait for it, still pending.
          if (await activeTurn(this.db, ref.surface, ref.id)) await this.pending.release(String(head.id));
          else await this.pending.failed(String(head.id), err instanceof Error ? err.message : String(err));
        }
        this.changed(ref);
        return;
      }
    });
  }

  /**
   * A turn on a pending-message surface ended. A completed turn hands the chat
   * to the next message; a failed or stopped one holds queued messages for the
   * user, except a steer, which asked to be delivered now.
   */
  async turnEnded(ref: ChatRef, status: string): Promise<void> {
    await this.deliverNext(ref, { steerOnly: status !== "completed" });
  }

  /** Edit a pending message, or switch it between queue and steer. */
  async updatePending(ref: ChatRef, id: string, change: { text?: string; mode?: ChatDeliveryMode }): Promise<ChatResult> {
    const handler = this.pendingHandler(ref);
    await handler.assertExists(ref);
    const row = await this.pending.update(ref, id, change);
    if (!row) throw await this.notWaiting(id);
    if (change.mode === "steer") {
      await this.steer(ref, handler);
      await this.deliverNext(ref, { steerOnly: true });
    }
    this.changed(ref);
    return { pending: pendingView((await this.pending.get(id)) ?? row) };
  }

  async removePending(ref: ChatRef, id: string): Promise<ChatResult> {
    await this.pendingHandler(ref).assertExists(ref);
    const row = await this.pending.remove(ref, id);
    if (!row) throw await this.notWaiting(id);
    this.changed(ref);
    return { removed: true, id };
  }

  /** Deliver held messages now; with `id`, retry that failed message first. */
  async deliverPending(ref: ChatRef, id?: string): Promise<ChatResult> {
    await this.pendingHandler(ref).assertExists(ref);
    if (id && !(await this.pending.retry(ref, id))) throw await this.notWaiting(id);
    await this.deliverNext(ref);
    this.changed(ref);
    const head = await this.pending.head(ref);
    return { delivering: true, waiting: await this.pending.waiting(ref), head: head ? pendingView(head) : null };
  }

  /** At boot: deliver what was waiting behind turns that completed. */
  async resumePending(): Promise<number> {
    let resumed = 0;
    for (const ref of await this.pending.recover()) {
      const handler = this.handlers.get(ref.surface);
      if (!handler?.pendingMessages) continue;
      const latest = await latestTurn(this.db, ref.surface, ref.id);
      if (latest && latest.status !== "completed") continue;
      await this.deliverNext(ref).catch(() => undefined);
      resumed += 1;
    }
    return resumed;
  }

  private pendingHandler(ref: ChatRef): ChatHandler {
    const handler = this.handler(ref);
    if (!handler.pendingMessages) throw new ChatError("This chat does not keep pending messages.");
    return handler;
  }

  private async notWaiting(id: string): Promise<ChatError> {
    const row = await this.pending.get(id);
    if (!row) return new ChatError("Pending message not found", 404);
    if (row.status === "delivered" || row.status === "delivering") {
      return new ChatError("This message has already been delivered, so it can no longer be changed.", 409);
    }
    return new ChatError("This message was removed.", 409);
  }

  /**
   * Reserve a request key. Returns null when this call owns it, or the stored
   * result of the request that already used it.
   */
  private async claimRequest(ref: ChatRef, key: string): Promise<ChatResult | null> {
    const deadline = Date.now() + PENDING_WAIT_MS;
    for (;;) {
      const claimed = await this.db.one(
        `insert into chat_requests (surface, chat_id, request_key) values ($1, $2, $3) on conflict do nothing returning request_key`,
        [ref.surface, ref.id, key],
      );
      if (claimed) return null;
      const row = await this.db.one<Row>(
        `select status, result, extract(epoch from now() - created_at) * 1000 as age_ms from chat_requests
          where surface = $1 and chat_id = $2 and request_key = $3`,
        [ref.surface, ref.id, key],
      );
      if (!row) continue;
      if (row.status === "done") return (row.result ?? {}) as ChatResult;
      if (Number(row.age_ms) > PENDING_STALE_MS) {
        await this.db.rows(`delete from chat_requests where surface = $1 and chat_id = $2 and request_key = $3 and status = 'pending'`, [ref.surface, ref.id, key]);
        continue;
      }
      if (Date.now() > deadline) throw new ChatError("This message is still being sent. Try again in a moment.", 409);
      await new Promise((resolve) => setTimeout(resolve, 50));
    }
  }

  private async finishRequest(ref: ChatRef, key: string, result: ChatResult) {
    await this.db.rows(
      `update chat_requests set status = 'done', result = $4::jsonb where surface = $1 and chat_id = $2 and request_key = $3`,
      [ref.surface, ref.id, key, JSON.stringify(result)],
    );
  }

  async stop(ref: ChatRef): Promise<ChatResult> {
    const handler = this.handler(ref);
    await handler.assertExists(ref);
    const active = await activeTurn(this.db, ref.surface, ref.id);
    if (!active) return { stopped: false };
    await handler.stop(ref, active);
    this.changed(ref);
    this.hooks.wake();
    return { stopped: true, turnId: String(active.id) };
  }

  async decide(ref: ChatRef, input: ChatDecideInput): Promise<ChatResult> {
    const handler = this.handler(ref);
    await handler.assertExists(ref);
    if (!(CHAT_SPECS[ref.surface].widgets as string[]).includes(input.widget)) {
      throw new ChatError(`A ${ref.surface} chat has no ${input.widget} decisions.`);
    }
    const result = await handler.decide(ref, input);
    this.changed(ref);
    this.hooks.wake();
    return result;
  }

  async view(ref: ChatRef, page: { before?: number; limit?: number } = {}): Promise<ChatView> {
    const handler = this.handler(ref);
    await handler.assertExists(ref);
    // Read before the page, so the page holds at least this version's events.
    const version =
      ref.surface === "workstream"
        ? Number((await this.db.one<{ version: unknown }>(`select version from workstreams where id = $1`, [ref.id]))?.version ?? 0)
        : undefined;
    const turn = turnState(await latestTurn(this.db, ref.surface, ref.id));
    const { entries, hasOlder } = await handler.project(ref, { before: page.before, limit: page.limit ?? 200, turn });
    const pending = handler.pendingMessages ? (await this.pending.list(ref)).map(pendingView) : [];
    const harness = choosable(ref) ? await this.harnessChoice(ref) : null;
    return { ref, spec: CHAT_SPECS[ref.surface], turn, entries, hasOlder, pending, harness, ...(version === undefined ? {} : { version }) };
  }

  /** The harness the user chose for this chat, or null for its default routing. */
  async harnessChoice(ref: ChatRef): Promise<ChatHarnessChoice | null> {
    const row = await this.db.one<Row>(
      `select adapter, profile_id, model from chat_harness_choices where surface = $1 and chat_id = $2`,
      [ref.surface, ref.id],
    );
    return row ? { adapter: String(row.adapter), profileId: row.profile_id ? String(row.profile_id) : null, model: row.model ? String(row.model) : null } : null;
  }

  /**
   * Record the user's harness choice for a chat (no adapter: back to the
   * default routing). It is stored as chosen, even when it cannot run right
   * now, so the intent is kept and the next send explains what is wrong.
   */
  async selectHarness(ref: ChatRef, input: { adapter?: string | null; model?: string | null; profileId?: string | null }): Promise<ChatResult> {
    await this.handler(ref).assertExists(ref);
    if (!choosable(ref)) throw new ChatError("This chat keeps its harness; it cannot be chosen here.");
    if (input.profileId && !input.adapter) throw new ChatError("Choose the harness for this account.");
    if (input.adapter) {
      await this.db.rows(
        `insert into chat_harness_choices (surface, chat_id, adapter, profile_id, model) values ($1, $2, $3, $4, $5)
         on conflict (surface, chat_id) do update set adapter = excluded.adapter, profile_id = excluded.profile_id, model = excluded.model, updated_at = now()`,
        [ref.surface, ref.id, input.adapter, input.profileId || null, input.model || null],
      );
    } else {
      await this.db.rows(`delete from chat_harness_choices where surface = $1 and chat_id = $2`, [ref.surface, ref.id]);
    }
    this.changed(ref);
    return { harness: await this.harnessChoice(ref) };
  }
}
