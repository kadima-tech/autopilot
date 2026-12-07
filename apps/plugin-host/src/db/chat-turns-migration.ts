import type { Db } from "./index";

/**
 * Move `planning_turns` and `design_executions` into `chat_turns` (C6).
 *
 * Runs on every boot after the chat store migration. With nothing to move it
 * costs two catalog lookups.
 *
 * For each legacy table that still exists:
 * 1. Rows are upserted into chat_turns in id-ordered batches, each its own
 *    statement. An interrupted boot resumes; a re-run overwrites earlier
 *    copies, so rows an older build changed after a downgrade win.
 * 2. Every legacy row must be present with the same status, or boot fails
 *    before anything is renamed.
 * 3. In one transaction, foreign keys that point at the legacy table and its
 *    one-active index are dropped and the table is renamed `<name>_legacy`
 *    (or merged into an existing legacy copy and dropped). The legacy copy
 *    goes in a later release.
 */
export const CHAT_TURNS_MARKER = "chat_turns.moved";

const BATCH = 1000;

export interface ChatTurnsMigrationOptions {
  log?: (message: string) => void;
  /** Rows per batch; tests shrink it to exercise resumption. */
  batch?: number;
  /** Test hook: runs after each committed batch. */
  afterBatch?: (table: string, copied: number) => Promise<void> | void;
}

export interface ChatTurnsMigrationResult {
  planningMoved: number;
  designMoved: number;
}

interface LegacyTurnTable {
  table: "planning_turns" | "design_executions";
  /** One-active index on the legacy table. The archive does not need it, and a merge after a downgrade would trip it. */
  activeIndex: string;
  /** Upsert of one batch: `$1` is the last copied id, `$2` the batch size. */
  copy: string;
  /** Fail chat_turns turns that collide with an active legacy turn for the same chat. */
  supersede: string;
  columns: string;
}

const UPSERT_COLUMNS = `status = excluded.status, adapter = excluded.adapter, model = excluded.model,
  runtime_id = excluded.runtime_id, lease_id = excluded.lease_id, token = excluded.token, epoch = excluded.epoch,
  expires_at = excluded.expires_at, progress = excluded.progress, error = excluded.error, data = excluded.data,
  finished_at = excluded.finished_at`;

const PLANNING: LegacyTurnTable = {
  table: "planning_turns",
  activeIndex: "planning_one_active_turn",
  columns: "id, conversation_id, request_key, status, adapter, model, runtime_id, lease_id, token, epoch, expires_at, error, created_at, finished_at",
  copy: `with batch as (
      select p.*, case when c.kind = 'breakout' then 'breakout' else 'planning' end as surface
        from planning_turns p join planning_conversations c on c.id = p.conversation_id
       where p.id > $1 order by p.id limit $2
    ), moved as (
      insert into chat_turns (id, surface, chat_id, conversation_id, request_key, status, adapter, model,
                              runtime_id, lease_id, token, epoch, expires_at, error, created_at, finished_at)
      select id, surface, conversation_id, conversation_id, request_key, status, adapter, model,
             runtime_id, lease_id, token, epoch, expires_at, error, created_at, finished_at
        from batch
      on conflict (id) do update set ${UPSERT_COLUMNS}
      returning id
    ) select count(*)::int as n, max(id) as last from moved`,
  supersede: `update chat_turns t set status = 'failed', finished_at = now(),
      error = 'Replaced by a turn an older Autopilot build queued for this conversation.'
     where t.surface in ('planning','breakout') and t.status in ('queued','running')
       and exists (select 1 from planning_turns p where p.conversation_id = t.chat_id
                    and p.status in ('queued','running') and p.id <> t.id)`,
};

const DESIGN: LegacyTurnTable = {
  table: "design_executions",
  activeIndex: "design_execution_active_idx",
  columns: "id, review_id, stage, status, harness, request, notes, progress, error, runtime_id, lease_id, epoch, expires_at, created_at",
  copy: `with batch as (
      select * from design_executions where id > $1 order by id limit $2
    ), moved as (
      insert into chat_turns (id, surface, chat_id, review_id, status, adapter, model, runtime_id, lease_id,
                              epoch, expires_at, progress, error, data, created_at)
      select id, 'design', review_id, review_id, status, harness, coalesce(request->>'model', ''), runtime_id, lease_id,
             epoch, expires_at, progress, error,
             jsonb_build_object('stage', stage, 'request', request, 'notes', notes), created_at
        from batch
      on conflict (id) do update set ${UPSERT_COLUMNS}
      returning id
    ) select count(*)::int as n, max(id) as last from moved`,
  supersede: `update chat_turns t set status = 'failed', finished_at = now(),
      error = 'Replaced by a stage an older Autopilot build queued for this review.'
     where t.surface = 'design' and t.status in ('queued','running')
       and exists (select 1 from design_executions e where e.review_id = t.chat_id
                    and e.status in ('queued','running') and e.id <> t.id)`,
};

export async function migrateChatTurns(db: Db, options: ChatTurnsMigrationOptions = {}): Promise<ChatTurnsMigrationResult> {
  const log = options.log ?? ((message: string) => console.log(`[db] chat turns: ${message}`));
  const planningMoved = await moveTable(db, PLANNING, log, options);
  const designMoved = await moveTable(db, DESIGN, log, options);
  return { planningMoved, designMoved };
}

async function tableExists(db: Db, name: string): Promise<boolean> {
  const row = await db.one<{ oid: string | null }>(`select to_regclass($1)::text as oid`, [name]);
  return Boolean(row?.oid);
}

async function moveTable(
  db: Db,
  source: LegacyTurnTable,
  log: (message: string) => void,
  options: ChatTurnsMigrationOptions,
): Promise<number> {
  if (!(await tableExists(db, source.table))) return 0;
  const started = Date.now();
  await db.rows(source.supersede);

  const size = Math.max(1, options.batch ?? (Number(process.env.AUTOPILOT_DB_MIGRATION_BATCH) || BATCH));
  let last = "";
  let copied = 0;
  for (;;) {
    const batch = await db.one<{ n: number; last: string | null }>(source.copy, [last, size]);
    const n = Number(batch?.n ?? 0);
    if (n === 0 || !batch?.last) break;
    copied += n;
    last = batch.last;
    if (process.env.AUTOPILOT_DB_LOG) console.error(`[db] chat turns: copied ${copied} ${source.table} row(s)`);
    await options.afterBatch?.(source.table, copied);
    if (n < size) break;
  }

  const legacy = `${source.table}_legacy`;
  const total = await db.tx(async (tx) => {
    const counted = await tx.one<{ total: number; missing: number }>(
      `select count(*)::int as total,
              count(*) filter (where not exists (
                select 1 from chat_turns t where t.id = s.id and t.status = s.status))::int as missing
         from ${source.table} s`,
    );
    const expected = Number(counted?.total ?? 0);
    if (Number(counted?.missing ?? 0) > 0) {
      throw new Error(`${source.table} copy mismatch: ${counted?.missing} of ${expected} row(s) are not in chat_turns`);
    }

    // A foreign key into the legacy table would refuse every new turn id.
    const keys = await tx.rows<{ conname: string; relname: string }>(
      `select c.conname, r.relname from pg_constraint c join pg_class r on r.oid = c.conrelid
        where c.contype = 'f' and c.confrelid = $1::regclass and r.relname not like '%\\_legacy'`,
      [source.table],
    );
    for (const key of keys) await tx.exec(`alter table "${key.relname}" drop constraint "${key.conname}"`);

    if (await tableExists(tx, legacy)) {
      await tx.exec(
        `insert into ${legacy} (${source.columns}) select ${source.columns} from ${source.table} on conflict do nothing;
         drop table ${source.table}`,
      );
    } else {
      await tx.exec(`alter table ${source.table} rename to ${legacy}; drop index if exists ${source.activeIndex}`);
    }
    await tx.rows(
      `insert into schema_markers (id, detail) values ($1, $2::jsonb)
       on conflict (id) do update set detail = schema_markers.detail || excluded.detail, applied_at = now()`,
      [CHAT_TURNS_MARKER, JSON.stringify({ [`${source.table}_${Date.now()}`]: { rows: expected } })],
    );
    return expected;
  });
  log(`moved ${total} ${source.table} row(s) into chat_turns in ${Date.now() - started}ms; kept ${legacy}`);
  return total;
}
