import type { ChatDecisionWidget, ChatEntry, ChatRef, ChatSurface, ChatTurnState, ChatView } from "@autopilot/contracts";
import type { Db } from "../../db";
import type { EventStore, StreamMessage } from "../store";
import { CHAT_SPECS } from "./specs";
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
  text: string;
  attachments?: unknown[];
  interrupt?: boolean;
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
  /** Throws ChatError(404) when the chat does not exist on this surface. */
  assertExists(ref: ChatRef): Promise<void>;
  /** A result the surface's own store already holds for this request key. */
  existing?(ref: ChatRef, requestKey: string): Promise<ChatResult | null>;
  enqueue(ref: ChatRef, input: ChatSendInput, active: Row | null): Promise<ChatResult>;
  stop(ref: ChatRef, active: Row): Promise<void>;
  decide(ref: ChatRef, input: ChatDecideInput): Promise<ChatResult>;
  project(ref: ChatRef, page: { before?: number; limit: number; turn: ChatTurnState | null }): Promise<{ entries: ChatEntry[]; hasOlder: boolean }>;
}

export interface ChatEngineHooks {
  /** Ask the dispatcher to look for work. */
  wake(): void;
}

const PENDING_WAIT_MS = 10_000;
/** A pending request older than this was abandoned by a crashed process. */
const PENDING_STALE_MS = 120_000;

function turnState(row: Row | null): ChatTurnState | null {
  if (!row) return null;
  return {
    id: String(row.id),
    status: row.status,
    adapter: String(row.adapter ?? ""),
    model: String(row.model ?? ""),
    profileId: row.profile_id ? String(row.profile_id) : null,
    error: row.error ?? null,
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

  constructor(
    private db: Db,
    private store: EventStore,
    handlers: ChatHandler[],
    private hooks: ChatEngineHooks = { wake: () => {} },
  ) {
    for (const handler of handlers) for (const surface of handler.surfaces) this.handlers.set(surface, handler);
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

  async send(ref: ChatRef, input: ChatSendInput): Promise<ChatResult> {
    const handler = this.handler(ref);
    const spec = CHAT_SPECS[ref.surface];
    await handler.assertExists(ref);
    if (input.attachments?.length && !spec.composer.attachments) throw new ChatError("This chat does not take attachments.");
    if ((input.adapter || input.profileId) && !spec.harness.allowPerTurnOverride) {
      throw new ChatError("A workstream follow-up keeps its harness. Fork the transcript to continue on another harness.");
    }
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
      const result = await handler.enqueue(ref, input, active);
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
    const turn = turnState(await latestTurn(this.db, ref.surface, ref.id));
    const { entries, hasOlder } = await handler.project(ref, { before: page.before, limit: page.limit ?? 200, turn });
    return { ref, spec: CHAT_SPECS[ref.surface], turn, entries, hasOlder };
  }
}
