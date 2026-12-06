import type { ChatSurface } from "@autopilot/contracts";
import type { Db } from "../../db";
import { StaleLeaseError } from "../lease-fence";
import { noteCredentialOutcome } from "../accounts";

type Row = Record<string, any>;

/** Surfaces whose turns live in chat_turns; workstream turns are runs. */
export type StoredTurnSurface = Exclude<ChatSurface, "workstream">;

export const TURN_LEASE_TTL = "60 seconds";

/** A design turn (alias `t`) with the stage fields design code reads. */
export const DESIGN_TURN_COLUMNS = `t.*, t.chat_id as review_id, t.adapter as harness, t.data->>'stage' as stage,
  t.data->'request' as request, coalesce(t.data->>'notes', '') as notes, t.data->'questions' as questions`;

/** Design turns in their former design_executions shape, for a `from` clause. */
export const DESIGN_TURNS = `(select ${DESIGN_TURN_COLUMNS} from chat_turns t where t.surface = 'design') design_turns`;

export interface TurnFence {
  runId: string;
  leaseId: string;
  epoch: number;
}

/** Turns leased by this process, by turn id, with the runtime holding each. */
export class ActiveTurns {
  private byTurn = new Map<string, string>();
  get size() { return this.byTurn.size; }
  set(turnId: string, runtimeId: string) { this.byTurn.set(turnId, runtimeId); }
  delete(turnId: string) { this.byTurn.delete(turnId); }
  forRuntime(runtimeId: string) { return [...this.byTurn.values()].filter((id) => id === runtimeId).length; }
}

/** Queued turns for these surfaces, oldest first. */
export function queuedTurns(db: Db, surfaces: readonly StoredTurnSurface[], limit = 30) {
  return db.rows<Row>(
    `select * from chat_turns where status = 'queued' and surface = any($1::text[]) order by created_at, id limit $2`,
    [surfaces, limit],
  );
}

/**
 * Move one queued turn to running for a runtime and bump its epoch.
 * Returns null when another dispatcher claimed it first.
 */
export async function claimTurn(
  db: Db,
  turnId: string,
  runtimeId: string,
  leaseId: string,
  extra: { token?: string | null; progress?: string } = {},
): Promise<{ epoch: number } | null> {
  const claimed = await db.one<Row>(
    `update chat_turns set status = 'running', runtime_id = $2, lease_id = $3, token = $4, epoch = epoch + 1,
            expires_at = now() + interval '${TURN_LEASE_TTL}', started_at = coalesce(started_at, now()),
            progress = coalesce($5, progress), waiting = null
      where id = $1 and status = 'queued' returning epoch`,
    [turnId, runtimeId, leaseId, extra.token ?? null, extra.progress ?? null],
  );
  return claimed ? { epoch: Number(claimed.epoch) } : null;
}

/**
 * The fence for every stored turn: the write must come from the runtime,
 * lease and epoch that hold a running, unexpired turn. A match renews the
 * lease; anything else is a StaleLeaseError and writes nothing.
 */
export async function fenceTurn(
  db: Db,
  surfaces: readonly StoredTurnSurface[],
  runtimeId: string,
  fence: TurnFence,
  options: { forUpdate?: boolean; message?: string } = {},
): Promise<Row> {
  const turn = await db.one<Row>(
    `select * from chat_turns where id = $1 and surface = any($5::text[]) and runtime_id = $2 and lease_id = $3
        and epoch = $4 and status = 'running' and expires_at > now()${options.forUpdate ? " for update" : ""}`,
    [fence.runId, runtimeId, fence.leaseId, fence.epoch, surfaces],
  );
  if (!turn) throw new StaleLeaseError(options.message ?? `Stale lease for turn ${fence.runId}`);
  await db.rows(`update chat_turns set expires_at = now() + interval '${TURN_LEASE_TTL}' where id = $1`, [turn.id]);
  return turn;
}

/** End a queued or running turn, and remember how its account fared. Returns the row only when this call ended it. */
export async function finishTurn(
  db: Db,
  turnId: string,
  status: "completed" | "failed" | "cancelled",
  fields: { error?: string | null; summary?: string | null; progress?: string } = {},
): Promise<Row | null> {
  const turn = await db.one<Row>(
    `update chat_turns set status = $2, error = $3, summary = coalesce($4, summary), progress = coalesce($5, progress),
            token = null, expires_at = null, finished_at = now()
      where id = $1 and status in ('queued','running') returning *`,
    [turnId, status, fields.error ?? null, fields.summary ?? null, fields.progress ?? null],
  );
  if (turn) await noteCredentialOutcome(db, turn.profile_id, status, fields.error);
  return turn;
}

/** The running, unexpired turn a tool token was minted for. Every tool endpoint authorises through this. */
export async function turnForToken(db: Db, token: string): Promise<Row | null> {
  if (!token) return null;
  return db.one<Row>(`select * from chat_turns where token = $1 and status = 'running' and expires_at > now()`, [token]);
}

export function runningTurns(db: Db, surfaces: readonly StoredTurnSurface[]) {
  return db.rows<Row>(`select id, runtime_id, surface, chat_id from chat_turns where status = 'running' and surface = any($1::text[])`, [surfaces]);
}

export function expiredTurns(db: Db, surfaces: readonly StoredTurnSurface[]) {
  return db.rows<Row>(
    `select id, runtime_id, surface, chat_id from chat_turns
      where status = 'running' and expires_at <= now() and surface = any($1::text[])`,
    [surfaces],
  );
}

/** The newest turn of a chat on any surface, workstream runs included. */
export function latestTurn(db: Db, surface: ChatSurface, chatId: string) {
  return db.one<Row>(
    `select * from chat_turns_all where surface = $1 and chat_id = $2 order by created_at desc, id desc limit 1`,
    [surface, chatId],
  );
}

/** Statuses during which a turn holds its chat. */
export const ACTIVE_TURN_STATUSES = ["queued", "leased", "running", "pending_approval"] as const;

/**
 * The turn holding a chat: an active one, or a workstream run stopped for a
 * steer until its worker reports the end. The steer is delivered then, on top
 * of the work the stopped run kept.
 */
export function activeTurn(db: Db, surface: ChatSurface, chatId: string) {
  return db.one<Row>(
    `select * from chat_turns_all where surface = $1 and chat_id = $2
        and (status = any($3::text[])
             or surface = 'workstream' and id in (select run_id from run_steering_interrupts))
      order by created_at desc, id desc limit 1`,
    [surface, chatId, ACTIVE_TURN_STATUSES],
  );
}

/**
 * Record why a queued turn has not started. `announce` tells the chat's
 * clients, and runs only when the reason changed: the dispatcher asks on
 * every pass, and the same answer is not news.
 */
export async function noteWaiting(db: Db, turnId: string, reason: string, announce: () => Promise<unknown>): Promise<void> {
  const changed = await db.one<Row>(
    `update chat_turns set waiting = $2 where id = $1 and status = 'queued' and waiting is distinct from $2 returning id`,
    [turnId, reason],
  );
  if (changed) await announce();
}
