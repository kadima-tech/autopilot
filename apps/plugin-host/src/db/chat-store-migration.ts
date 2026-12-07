import type { Db } from "./index";

/**
 * Move every chat into `events` (the single chat store).
 *
 * Runs on every boot after the schema, and must be cheap when there is nothing
 * to do: one catalog lookup and one primary-key read of `schema_markers`.
 *
 * 1. `planning_events` is copied into `events` in one transaction, verified by
 *    count, and renamed to `planning_events_legacy`. Gated on the table
 *    existing rather than on a marker, so rows an older build wrote after a
 *    downgrade are moved on the next upgrade too.
 * 2. Workstream rows get `chat_surface = 'workstream'`, `chat_id =
 *    workstream_id`, `turn_id = run_id` in primary-key ranges, each its own
 *    statement. An interrupted backfill resumes from the first unconverted row;
 *    the marker is written only after the last range.
 */
export const CHAT_STORE_BACKFILL_MARKER = "chat_store.workstream_backfill";
export const CHAT_STORE_PLANNING_MARKER = "chat_store.planning_events";

const BACKFILL_RANGE = 5000;

export interface ChatStoreMigrationOptions {
  log?: (message: string) => void;
  /** Rows per backfill statement; tests shrink it to exercise resumption. */
  range?: number;
  /** Test hook: runs after each committed backfill range. */
  afterRange?: (lastSeq: number) => Promise<void> | void;
}

export interface ChatStoreMigrationResult {
  planningMoved: number;
  workstreamBackfilled: number;
}

export async function migrateChatStore(db: Db, options: ChatStoreMigrationOptions = {}): Promise<ChatStoreMigrationResult> {
  const log = options.log ?? ((message: string) => console.log(`[db] chat store: ${message}`));
  const planningMoved = await movePlanningEvents(db, log);
  const workstreamBackfilled = await backfillWorkstreamRows(db, log, options);
  return { planningMoved, workstreamBackfilled };
}

async function tableExists(db: Db, name: string): Promise<boolean> {
  const row = await db.one<{ oid: string | null }>(`select to_regclass($1)::text as oid`, [name]);
  return Boolean(row?.oid);
}

async function movePlanningEvents(db: Db, log: (message: string) => void): Promise<number> {
  if (!(await tableExists(db, "planning_events"))) return 0;
  const started = Date.now();
  const moved = await db.tx(async (tx) => {
    const source = await tx.one<{ n: number }>(`select count(*)::int as n from planning_events`);
    const expected = Number(source?.n ?? 0);
    const top = await tx.one<{ n: string }>(`select coalesce(max(seq), 0)::bigint as n from events`);
    const base = Number(top?.n ?? 0);

    // Explicit seqs keep each conversation's order exactly; an INSERT … SELECT
    // … ORDER BY does not promise the serial follows the sort.
    await tx.rows(
      `insert into events (seq, workstream_id, run_id, type, payload, actor_id, created_at, chat_surface, chat_id, turn_id)
       select $1::bigint + row_number() over (order by e.seq),
              null, null, e.type, e.payload, 'local-user', e.created_at,
              case when c.kind = 'breakout' then 'breakout' else 'planning' end,
              e.conversation_id, e.turn_id
         from planning_events e
         join planning_conversations c on c.id = e.conversation_id`,
      [base],
    );
    const copied = await tx.one<{ n: number }>(
      `select count(*)::int as n from events where seq > $1 and chat_surface in ('planning','breakout')`,
      [base],
    );
    if (Number(copied?.n ?? 0) !== expected) {
      throw new Error(`planning_events copy mismatch: expected ${expected}, copied ${copied?.n ?? 0}`);
    }
    if (expected > 0) {
      await tx.rows(`select setval(pg_get_serial_sequence('events','seq'), $1::bigint)`, [base + expected]);
    }

    if (await tableExists(tx, "planning_events_legacy")) {
      // A downgrade recreated planning_events with a fresh sequence, so its
      // seqs collide with the legacy copy's; let the legacy table renumber.
      await tx.exec(
        `insert into planning_events_legacy (conversation_id, turn_id, type, payload, created_at)
           select conversation_id, turn_id, type, payload, created_at from planning_events order by seq;
         drop table planning_events`,
      );
    } else {
      await tx.exec(`alter table planning_events rename to planning_events_legacy`);
    }
    await tx.rows(
      `insert into schema_markers (id, detail) values ($1, $2::jsonb)
       on conflict (id) do update set detail = schema_markers.detail || excluded.detail, applied_at = now()`,
      [CHAT_STORE_PLANNING_MARKER, JSON.stringify({ [`moved_${Date.now()}`]: { rows: expected, firstSeq: base + 1, lastSeq: base + expected } })],
    );
    return expected;
  });
  log(`moved ${moved} planning event(s) into events in ${Date.now() - started}ms; kept planning_events_legacy`);
  return moved;
}

async function backfillWorkstreamRows(
  db: Db,
  log: (message: string) => void,
  options: ChatStoreMigrationOptions,
): Promise<number> {
  const done = await db.one(`select 1 from schema_markers where id = $1`, [CHAT_STORE_BACKFILL_MARKER]);
  if (done) return 0;
  const started = Date.now();
  const bounds = await db.one<{ lo: string | null; hi: string | null }>(
    `select min(seq)::bigint as lo, max(seq)::bigint as hi from events
      where chat_surface is null and workstream_id is not null`,
  );
  const range = Math.max(1, options.range ?? BACKFILL_RANGE);
  let total = 0;
  if (bounds?.lo !== null && bounds?.lo !== undefined) {
    const hi = Number(bounds.hi);
    for (let from = Number(bounds.lo); from <= hi; from += range) {
      const updated = await db.one<{ n: number }>(
        `with converted as (
           update events set chat_surface = 'workstream', chat_id = workstream_id, turn_id = run_id
            where seq >= $1 and seq < $2 and chat_surface is null and workstream_id is not null
            returning 1
         ) select count(*)::int as n from converted`,
        [from, from + range],
      );
      total += Number(updated?.n ?? 0);
      await options.afterRange?.(from + range - 1);
    }
  }
  await db.rows(
    `insert into schema_markers (id, detail) values ($1, $2::jsonb) on conflict (id) do nothing`,
    [CHAT_STORE_BACKFILL_MARKER, JSON.stringify({ rows: total })],
  );
  if (total > 0) log(`backfilled ${total} workstream event(s) in ${Date.now() - started}ms`);
  return total;
}
